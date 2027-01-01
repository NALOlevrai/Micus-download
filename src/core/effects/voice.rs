//! Voice style: the real voice, pitch-corrected to the take's key (`psola`), and finished in one tap. A style bundles the retune
//! speed, copies of the tuned voice, a vocoder under it, saturation, compression, echo and reverb; Amount blends the result with the
//! original voice. Offline only (a block effect's render); the room's tail needs the padding a block gives (`Timing::Tail`).
//! A track holds one `VoiceSet` (the right panel's VOICE section: a style to start from and the `KNOBS`) for all its audio
//! blocks; the vocoder uses the track's instrument as their carrier (`render_set`). The Effects menu and the CLI have no
//! track: they run a style as it comes (`VoiceStyle`), with the built-in saws as carrier.

use super::{
    more::add_wet,
    psola::{self, harmony_offsets, Pitch, LAG},
    vocoder::{self, soft_limit, Osc},
    Effect, Param, Timing,
};
use crate::core::{
    decode,
    instrument::{render::carrier, Bend, Note, Sound},
    sys,
    task::TaskCtl,
    Error, Result,
};
use serde::{Deserialize, Serialize};

/// The styles in the order of the Style value, and their names (the bubble's chips, the CLI).
pub const NAMES: [&str; 7] = ["Natural", "Pop", "Choir", "Robot", "Talk box", "Deep", "Normal"];
/// The order the lists show them in.
pub const SHOWN: [usize; NAMES.len()] = [NORMAL as usize, 0, 1, 2, 3, 4, 5];
/// The voice as it was recorded: with its own knobs nothing runs (`VoiceSet::is_dry`), and Tune at 0 is no correction at all.
pub(super) const NORMAL: u8 = 6;
/// Where the copies of the voice are dulled (Hz).
pub(super) const COPY_HZ: f32 = 5000.0;
/// Above this (Hz) the style adds "air".
pub(super) const AIR_HZ: f32 = 3500.0;
/// The style an old song's Vocoder step becomes.
pub const TALK_BOX: f32 = 4.0;

/// One knob of the VOICE section: its field's name in a song, its label, what it does (on hover) and its range (0 = the stage is off, Tune apart).
pub struct Knob {
    pub id: &'static str,
    pub label: &'static str,
    pub tip: &'static str,
    pub min: f32,
    pub max: f32,
}

impl Knob {
    const fn new(id: &'static str, label: &'static str, tip: &'static str) -> Knob {
        Knob { id, label, tip, min: 0.0, max: 100.0 }
    }

    pub fn show(&self, v: f32) -> String {
        if self.min == 0.0 { format!("{v:.0}%") } else if v == 0.0 { "0".into() } else { format!("{v:+.0}") }
    }

    /// Inside the range; 0 when it is not a number.
    fn clamp(&self, v: f32) -> f32 {
        if v.is_finite() { v.clamp(self.min, self.max) } else { 0.0 }
    }
}

/// The knobs in the order of the panel (5 to a row), of `VoiceSet::knobs` and of `Style::knobs`.
pub const KNOBS: [Knob; 15] = [
    Knob::new("tune", "Tune", "0 = a soft, slow correction (none on Normal), 100 = every note snapped at once"),
    Knob::new("harmony", "Harmony", "Other voices singing along above yours"),
    Knob::new("amount", "Amount", "How much of the styled voice against the real one"),
    Knob { min: -12.0, max: 12.0, ..Knob::new("pitch", "Pitch", "The whole voice lower or higher") },
    Knob::new("vibrato", "Vibrato", "A slow wobble on the held notes"),
    Knob { min: -100.0, ..Knob::new("size", "Size", "Left = a child's voice, right = a giant's, on the same notes") },
    Knob::new("air", "Air", "Brings out the breath and the clear top of the voice"),
    Knob::new("drive", "Drive", "Warm distortion"),
    Knob::new("punch", "Punch", "Quiet words come up, loud ones stay in place"),
    Knob::new("robot", "Robot", "The track's instrument sings your words"),
    Knob::new("low", "Low", "Your voice again, much deeper"),
    Knob::new("high", "High", "Your voice again, much higher"),
    Knob::new("reverb", "Reverb", "A room around the voice"),
    Knob::new("echo", "Echo", "Repeats that fade away"),
    Knob::new("width", "Width", "The voice doubled on the left and the right"),
];

/// What a track holds for its voice (the VOICE section): the style it started from (the name shown) and the knobs (see `KNOBS`).
/// A song made before a knob existed gets its style's own value for it (`Saved`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(from = "Saved")]
pub struct VoiceSet {
    pub style: u8,
    /// 0 = a soft, slow correction, 100 = every note snapped at once.
    pub tune: f32,
    /// Level of the harmony copies (a 3rd and a 5th above, the octave too for the voice copies).
    pub harmony: f32,
    /// Dry/wet.
    pub amount: f32,
    /// Whole semitones the tuned voice is moved, and all that follows it (copies, carrier).
    pub pitch: f32,
    /// Depth of a `VIBRATO_HZ` wobble of the sung note.
    pub vibrato: f32,
    /// The formants: -100 = a child's, 100 = a giant's, the note stays.
    pub size: f32,
    /// How much of what is above `AIR_HZ` is added again.
    pub air: f32,
    /// Soft saturation.
    pub drive: f32,
    /// How hard it is compressed.
    pub punch: f32,
    /// Level of the vocoder under the voice.
    pub robot: f32,
    /// Level of a copy an octave below, and of one an octave above.
    pub low: f32,
    pub high: f32,
    pub reverb: f32,
    pub echo: f32,
    /// Level of the two detuned doubles, left and right.
    pub width: f32,
    /// The key all the track's takes are tuned to (0 = C): the song's when the first one was made, else guessed from all of them
    /// (`render::voice_key`); `None`: guessed from what is heard.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tonic: Option<u8>,
}

/// A `VoiceSet` as a song holds it: the knobs it knows.
#[derive(Deserialize)]
struct Saved {
    style: u8,
    #[serde(default)]
    tonic: Option<u8>,
    #[serde(flatten)]
    knobs: std::collections::BTreeMap<String, serde_json::Value>,
}

impl From<Saved> for VoiceSet {
    fn from(s: Saved) -> VoiceSet {
        let mut set = VoiceSet { style: s.style, tonic: s.tonic, ..VoiceSet::of(s.style as usize, 100.0) };
        for (k, to) in KNOBS.iter().zip(set.knobs()) {
            if let Some(v) = s.knobs.get(k.id).and_then(serde_json::Value::as_f64) {
                *to = v as f32;
            }
        }
        set
    }
}

impl VoiceSet {
    /// `style`'s own knobs.
    pub fn of(style: usize, amount: f32) -> VoiceSet {
        let i = style.min(STYLES.len() - 1);
        let mut set = VoiceSet { style: i as u8, tune: 0.0, harmony: 0.0, amount: 0.0, pitch: 0.0, vibrato: 0.0, size: 0.0, air: 0.0, drive: 0.0, punch: 0.0, robot: 0.0, low: 0.0, high: 0.0, reverb: 0.0, echo: 0.0, width: 0.0, tonic: None };
        set.knobs().into_iter().zip(STYLES[i].knobs).for_each(|(k, v)| *k = v);
        VoiceSet { amount, ..set }
    }

    /// The knobs, in the order of `KNOBS`.
    pub fn knobs(&mut self) -> [&mut f32; KNOBS.len()] {
        [
            &mut self.tune, &mut self.harmony, &mut self.amount, &mut self.pitch, &mut self.vibrato,
            &mut self.size, &mut self.air, &mut self.drive, &mut self.punch, &mut self.robot,
            &mut self.low, &mut self.high, &mut self.reverb, &mut self.echo, &mut self.width,
        ]
    }

    /// True when the track's instrument is heard in the voice (the vocoder sings with it).
    pub fn plays_instrument(&self) -> bool {
        self.robot > 0.0
    }

    /// Natural at full Amount: what a new voice take starts with.
    pub fn natural() -> VoiceSet {
        VoiceSet::of(0, 100.0)
    }

    /// Checked: out of range or not finite values (a damaged song) are brought back.
    pub fn clamped(mut self) -> VoiceSet {
        KNOBS.iter().zip(self.knobs()).for_each(|(k, v)| *v = k.clamp(*v));
        VoiceSet { style: self.style.min(STYLES.len() as u8 - 1), pitch: self.pitch.round(), tonic: self.tonic.filter(|t| *t < 12), ..self }
    }

    /// Normal with nothing turned up: what comes out is what went in, whatever the Amount.
    pub(crate) fn is_dry(&self) -> bool {
        VoiceSet { tonic: None, ..*self } == VoiceSet::of(NORMAL as usize, self.amount)
    }

    /// The voice itself is made again from grains; on Normal only when a knob asks for another pitch or size.
    pub(super) fn repitches(&self) -> bool {
        self.style != NORMAL || self.tune > 0.0 || self.pitch != 0.0 || self.vibrato > 0.0 || self.size != 0.0
    }

    /// The voice `dry` and the styled one at `amount` (0..1). A voice made again from grains is not in step with the real one: half of each would be
    /// 3 dB under either.
    pub(super) fn blend(&self, dry: f32, wet: f32, amount: f32) -> f32 {
        let x = dry * (1.0 - amount) + amount * wet;
        if amount < 1.0 && self.repitches() { soft_limit(x / ((1.0 - amount).powi(2) + amount * amount).sqrt()) } else { x }
    }

    /// How much of the way to the note Tune goes: all of it from 60; at 0, 40 % (nothing on Normal).
    pub(super) fn strength(&self) -> f32 {
        let up = (self.tune / 60.0).clamp(0.0, 1.0);
        if self.style == NORMAL { up } else { 0.4 + 0.6 * up }
    }

    /// Semitones Pitch and Vibrato move a sung note by, `t` seconds into the sound.
    pub(super) fn moved(&self, t: f64) -> f32 {
        let wobble = if self.vibrato > 0.0 { self.vibrato / 100.0 * VIBRATO_ST * ((VIBRATO_HZ * t).fract() as f32 * std::f32::consts::TAU).sin() } else { 0.0 };
        self.pitch + wobble
    }

    /// The formants' frequencies are multiplied by this: above 1 = a smaller head.
    pub(super) fn formant(&self) -> f32 {
        if self.size == 0.0 { 1.0 } else { (-self.size / 100.0 * SIZE_ST / 12.0).exp2() }
    }

    /// The tuned voice's grains can leave holes: moved down there are fewer of them, a small head makes them shorter.
    pub(super) fn holes(&self) -> bool {
        self.pitch < 0.0 || self.size < 0.0
    }

    /// How loud each of `LAYERS` is. In a style made of the vocoder (Robot, Talk box) Harmony comes in through the carrier; the
    /// voice's own copies take over as Robot is turned down.
    pub(super) fn layers(&self) -> [f32; LAYERS.len()] {
        let sings = STYLES[self.style as usize].knobs[ROBOT];
        let copies = self.harmony / 100.0 * if sings > 0.0 { (1.0 - self.robot / sings).max(0.0) } else { 1.0 };
        let (low, high, width) = (self.low / 100.0, self.high / 100.0, self.width / 100.0);
        [low, copies, copies, copies, high, width, width]
    }
}

/// Vibrato: its speed, and how far it goes each way at 100 (semitones; under the 3 quarters that make a new note of the carrier).
const VIBRATO_HZ: f64 = 5.5;
const VIBRATO_ST: f32 = 0.6;
/// How far Size moves the formants at its ends (semitones).
const SIZE_ST: f32 = 5.0;

/// What a cache of a track's voice was rendered from: the knobs and the instrument (every setting of its sound) that sings the carrier.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VoiceFx {
    pub set: VoiceSet,
    pub sound: Vec<f32>,
}

impl VoiceFx {
    pub fn new(set: VoiceSet, sound: &Sound) -> VoiceFx {
        VoiceFx { set, sound: sound.0.to_vec() }
    }

    pub fn sound(&self) -> Option<Sound> {
        Some(Sound(self.sound.as_slice().try_into().ok()?))
    }
}

/// Retune time (ms) of a Tune: 100 snaps at once (0.1 ms), 50 takes 25 ms, 0 takes 200 ms.
pub fn tau_ms(tune: f32) -> f32 {
    200.0 * (1.0 - tune / 100.0).clamp(0.0, 1.0).powi(3)
}

/// How far above the tuned note a copy of the voice sings.
#[derive(Clone, Copy)]
pub(super) enum Iv {
    /// The 3rd and the 5th above the note, inside the key.
    Third,
    Fifth,
    Semitones(f32),
}

/// A copy of the tuned voice (its own pitch-shift of the real voice): `cents` out of tune, `delay_ms` late, `gain` against the voice, `pan` -1..1.
#[derive(Clone, Copy)]
pub(super) struct Layer {
    pub iv: Iv,
    pub cents: f32,
    pub delay_ms: f32,
    pub gain: f32,
    pub pan: f32,
}

impl Layer {
    /// Semitones from the voice's note `n` up to this copy, in the major scale on `tonic`.
    pub fn above(&self, n: f32, tonic: usize) -> f32 {
        self.cents / 100.0
            + match self.iv {
                Iv::Third => harmony_offsets(n, tonic).0,
                Iv::Fifth => harmony_offsets(n, tonic).1,
                Iv::Semitones(s) => s,
            }
    }
}

pub(super) struct Style {
    /// Level of the tuned voice in the result.
    pub voice: f32,
    /// Saws stacked in the vocoder's carrier when no instrument plays it.
    pub saws: usize,
    /// The knobs the style sets, in the order of `KNOBS`.
    pub knobs: [f32; KNOBS.len()],
}

/// Robot's place in `KNOBS`.
const ROBOT: usize = 9;

#[rustfmt::skip]
pub(super) const STYLES: [Style; NAMES.len()] = [
    //                                  tune harm amount pitch vib | size air drive punch robot | low high reverb echo width
    Style { voice: 1.0, saws: 3, knobs: [60.0, 0.0, 100.0, 0.0, 0.0, 0.0, 30.0, 0.0, 40.0, 0.0, 0.0, 0.0, 25.0, 0.0, 0.0] },
    Style { voice: 1.0, saws: 3, knobs: [100.0, 0.0, 100.0, 0.0, 0.0, 0.0, 40.0, 0.0, 70.0, 0.0, 0.0, 0.0, 45.0, 0.0, 0.0] },
    Style { voice: 1.0, saws: 3, knobs: [100.0, 100.0, 100.0, 0.0, 0.0, 0.0, 30.0, 0.0, 50.0, 0.0, 0.0, 0.0, 60.0, 0.0, 0.0] },
    Style { voice: 0.5, saws: 3, knobs: [100.0, 0.0, 100.0, 0.0, 0.0, 0.0, 40.0, 0.0, 50.0, 50.0, 0.0, 0.0, 20.0, 0.0, 0.0] },
    Style { voice: 0.25, saws: 7, knobs: [100.0, 0.0, 100.0, 0.0, 0.0, 0.0, 70.0, 0.0, 40.0, 100.0, 0.0, 0.0, 30.0, 0.0, 0.0] },
    Style { voice: 1.0, saws: 3, knobs: [70.0, 0.0, 100.0, 0.0, 0.0, 0.0, 30.0, 0.0, 50.0, 0.0, 80.0, 0.0, 30.0, 0.0, 0.0] },
    Style { voice: 1.0, saws: 3, knobs: [0.0, 0.0, 100.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0] },
];

/// The copies of the voice the knobs bring in (`VoiceSet::layers`): Low; Harmony's 3rd, 5th and octave above, panned; High; Width's
/// two doubles, off the voice by a few cents and more than 10 ms late, so the two sides added up (mono) do not cancel it.
pub(super) const LAYERS: [Layer; 7] = [
    Layer { iv: Iv::Semitones(-12.0), cents: 0.0, delay_ms: 0.0, gain: 1.0, pan: 0.0 },
    Layer { iv: Iv::Third, cents: 8.0, delay_ms: 14.0, gain: 0.4, pan: -0.6 },
    Layer { iv: Iv::Fifth, cents: -7.0, delay_ms: 22.0, gain: 0.35, pan: 0.6 },
    Layer { iv: Iv::Semitones(12.0), cents: 4.0, delay_ms: 9.0, gain: 0.18, pan: 0.0 },
    Layer { iv: Iv::Semitones(12.0), cents: 5.0, delay_ms: 6.0, gain: 0.8, pan: 0.0 },
    Layer { iv: Iv::Semitones(0.0), cents: -9.0, delay_ms: 12.0, gain: 0.5, pan: -1.0 },
    Layer { iv: Iv::Semitones(0.0), cents: 9.0, delay_ms: 19.0, gain: 0.5, pan: 1.0 },
];
/// Level of the harmony carrier against the lead one (the vocoder styles).
pub(super) const HARMONY_CARRIER: f32 = 0.6;

pub struct VoiceStyle;

impl Effect for VoiceStyle {
    fn key(&self) -> &'static str {
        "voice-style"
    }
    fn name(&self) -> &'static str {
        "Voice style"
    }
    fn description(&self) -> &'static str {
        "Autotune and finish the voice: Natural, Pop, Choir, Robot, Talk box, Deep, or Normal = as recorded (Style 0-6)"
    }
    fn needs_selection(&self) -> bool {
        false
    }
    fn params(&self) -> &'static [Param] {
        &[
            Param { key: "style", label: "Style 0-6", default: 1.0, min: 0.0, max: 6.0, unit: "" },
            Param { key: "amount", label: "Amount", default: 100.0, min: 0.0, max: 100.0, unit: "%" },
        ]
    }
    fn timing(&self) -> Timing {
        Timing::Tail
    }
    fn in_batch(&self) -> bool {
        true
    }
    fn process(&self, audio: &mut [Vec<f32>], rate: u32, values: &[f32], ctl: &TaskCtl) -> Result<()> {
        render_set(audio, rate, &VoiceSet::of(values[0].round() as usize, values[1]), None, ctl)
    }
}

/// The voice of `audio` (one buffer per channel) styled by `set`; `carrier` is the sound a vocoder style plays (`None`, or a sound
/// that makes no audio: the built-in saws).
pub fn render_set(audio: &mut [Vec<f32>], rate: u32, set: &VoiceSet, carrier: Option<&Sound>, ctl: &TaskCtl) -> Result<()> {
    let set = set.clamped();
    let (style, amount) = (&STYLES[set.style as usize], set.amount / 100.0);
    let n = audio.first().map_or(0, Vec::len);
    if amount == 0.0 || n == 0 || set.is_dry() {
        return Ok(());
    }
    // The voice, its tuned copy, the layers, and what the vocoder and each copy hold meanwhile, all full length.
    decode::check_fits(decode::estimate_bytes(n as u64 * 16, 1), sys::free_ram()).map_err(|_| Error::Msg("Too long for voice style.".into()))?;
    let mono: Vec<f32> = (0..n).map(|i| audio.iter().map(|c| c[i]).sum::<f32>() / audio.len() as f32).collect();
    let wet = styled(&mono, audio, rate, &set, style, carrier, ctl)?;
    for (c, ch) in audio.iter_mut().enumerate() {
        let w = &wet[c % wet.len()];
        // Only the wet voice is limited: the dry part stays as it was.
        ch.iter_mut().zip(w).for_each(|(d, w)| *d = set.blend(*d, soft_limit(*w), amount));
    }
    Ok(())
}

/// `render_set` for a cache's key (a track's voice and its instrument).
pub fn render_fx(audio: &mut [Vec<f32>], rate: u32, fx: &VoiceFx, ctl: &TaskCtl) -> Result<()> {
    render_set(audio, rate, &fx.set, fx.sound().as_ref(), ctl)
}

/// The wet voice, one buffer per side (1 or 2) of `audio`, whose sides added up are `mono`.
fn styled(mono: &[f32], audio: &[Vec<f32>], rate: u32, set: &VoiceSet, style: &Style, carrier: Option<&Sound>, ctl: &TaskCtl) -> Result<Vec<Vec<f32>>> {
    let (n, sides) = (mono.len(), audio.len().min(2));
    let pitch = Pitch::analyse(mono, rate, ctl)?;
    let tonic = set.tonic.map_or_else(|| pitch.tonic(), usize::from);
    let notes = pitch.notes(tonic);
    let voiced = psola::find_voiced(mono, &pitch, ctl)?;
    let harmony = set.harmony / 100.0;
    let mut main = pitch.shifts_by(&notes, tau_ms(set.tune), set.strength());
    for (k, (s, _)) in main.iter_mut().zip(&notes).enumerate().filter(|(_, (_, n))| n.is_some()) {
        *s += set.moved((k * pitch.hop) as f64 / rate as f64);
    }
    let formant = set.formant();
    // What the voice is before the finish, and its loudness, that the result gets back.
    let (tuned, mut wet, r_in) = if set.repitches() {
        let tuned = psola::shift(mono, &voiced, &pitch, &main, formant, ctl)?;
        let tuned = if set.holes() { tuned.closed(&voiced) } else { tuned }.into_tuned(mono);
        let mut wet = vec![vec![0.0; n]; sides];
        add(&mut wet, &tuned, style.voice, 0.0, 0);
        (tuned, wet, rms_where(mono, mono, |_| true))
    } else {
        // The recorded voice, its two sides as they are.
        (mono.to_vec(), audio[..sides].to_vec(), mean_rms(&audio[..sides]))
    };
    // Voiced parts only: a copy of an 's' would be a slap.
    for (c, k) in LAYERS.iter().zip(set.layers()).filter(|(_, k)| *k > 0.0) {
        ctl.check()?;
        // Tune corrects the voice; the copy is always its whole interval away from it.
        let shift: Vec<f32> = main.iter().zip(&notes).map(|(s, n)| s + n.map_or(0.0, |n| c.above(n, tonic))).collect();
        let copy = psola::shift(mono, &voiced, &pitch, &shift, formant, ctl)?;
        // A pitch moved down is quieter (fewer grains): bring it to the voice's level.
        let level = rms_where(&copy.wet, &copy.cover, |c| c > 0.5);
        let g = if level > 1e-9 { (rms_where(mono, &copy.cover, |c| c > 0.5) / level).clamp(0.5, 2.5) } else { 1.0 };
        // A pitch-shifted breath is rough up high: the copies are a little duller than the voice.
        let mut dull = copy.wet;
        lowpass(&mut dull, rate, COPY_HZ);
        add(&mut wet, &dull, c.gain * k * g, c.pan, (c.delay_ms * rate as f32 / 1000.0) as usize);
    }
    if set.robot > 0.0 {
        let (saws, gain) = (style.saws, set.robot / 100.0);
        let sung: Vec<Option<f32>> = pitch.midi.iter().zip(&main).map(|(m, s)| m.map(|m| m + s)).collect();
        let lead = notes_of(&sung, &pitch);
        let audio = instrument_audio(carrier, &lead, n, rate, ctl)?;
        let osc = audio.as_deref().map_or(Osc::Saws(saws), Osc::Audio);
        add(&mut wet, &vocoder::vocode(&tuned, &pitch, &[&sung], osc, ctl)?, gain, 0.0, 0);
        if harmony > 0.0 {
            // A 3rd and a 5th above the sung pitch, in the key: the same carrier, played higher.
            let above = |pick: fn((f32, f32)) -> f32| -> Vec<Option<f32>> { sung.iter().zip(&notes).map(|(s, n)| s.zip(*n).map(|(s, n)| s + pick(harmony_offsets(n, tonic)))).collect() };
            let (third, fifth) = (above(|o| o.0), above(|o| o.1));
            let key = moved_key(tonic, set.pitch);
            let audio = instrument_audio(carrier, &[third_of(&lead, key), fifth_of(&lead, key)].concat(), n, rate, ctl)?;
            let osc = audio.as_deref().map_or(Osc::Saws(saws), Osc::Audio);
            add(&mut wet, &vocoder::vocode(&tuned, &pitch, &[&third, &fifth], osc, ctl)?, gain * harmony * HARMONY_CARRIER, 0.0, 0);
        }
    }
    drop(tuned);
    let mut levels: Vec<f32> = pitch.frames.iter().map(|f| f.level()).collect();
    levels.sort_by(f32::total_cmp);
    let loud = levels.get(levels.len() * 95 / 100).copied().unwrap_or(0.0);
    compress(&mut wet, set.punch / 100.0, loud * 0.5, rate, ctl)?;
    if set.drive > 0.0 && loud > 1e-6 {
        ctl.check()?;
        let d = Drive::new(set.drive / 100.0);
        wet.iter_mut().flatten().for_each(|v| *v = d.tick(*v, loud));
    }
    for ch in wet.iter_mut().filter(|_| set.air > 0.0) {
        let mut low = ch.clone();
        lowpass(&mut low, rate, AIR_HZ);
        ch.iter_mut().zip(&low).for_each(|(v, l)| *v += set.air / 100.0 * (*v - l));
    }
    if set.echo > 0.0 || set.reverb > 0.0 {
        add_wet(&mut wet, rate, set.echo / 100.0, set.reverb / 100.0, ctl)?;
    }
    // Same loudness as the voice: a silent voice stays silent.
    let r_wet = mean_rms(&wet);
    if r_wet > 1e-9 {
        let g = (r_in / r_wet).clamp(0.25, 4.0);
        wet.iter_mut().flatten().for_each(|v| *v *= g);
    }
    Ok(wet)
}

/// The key a voice sung in `tonic` is in once moved by Pitch.
pub(super) fn moved_key(tonic: usize, pitch: f32) -> usize {
    (tonic as i32 + pitch as i32).rem_euclid(12) as usize
}

/// The notes a sung line (a MIDI pitch per frame, `None` = no pitch) makes, with the glide inside each: a new note where the pitch
/// leaves the current one by more than 3 quarters of a semitone, so a snapped line is plain notes and a soft one is notes that bend.
fn notes_of(sung: &[Option<f32>], p: &Pitch) -> Vec<Note> {
    let (hop, lag) = (p.hop as u64, (LAG * p.rate as f32) as u64);
    // The sample frame `k` is sung at.
    let at = |k: usize| ((k as u64 + 1) * hop).saturating_sub(lag);
    let close = |out: &mut Vec<Note>, from: usize, to: usize, key: i32, pts: &[(u32, i16)]| {
        let (a, b) = (at(from).saturating_sub(hop / 2), at(to - 1) + hop / 2);
        if (0..=127).contains(&key) {
            out.push(Note { start: a, len: (b - a).max(1), key: key as u8, velocity: 100, bend: Bend::from_points(pts) });
        }
    };
    let mut out = Vec::new();
    let mut k = 0;
    while k < sung.len() {
        let Some(first) = sung[k] else {
            k += 1;
            continue;
        };
        let (mut key, mut from, mut pts) = (first.round() as i32, k, Vec::new());
        while let Some(Some(m)) = sung.get(k) {
            if (m - key as f32).abs() > 0.75 {
                close(&mut out, from, k, key, &pts);
                (key, from) = (m.round() as i32, k);
                pts.clear();
            }
            pts.push((((k - from) as u64 * hop) as u32, ((m - key as f32) * 100.0) as i16));
            k += 1;
        }
        close(&mut out, from, k, key, &pts);
    }
    out
}

/// `notes` a 3rd above, in the major scale on `tonic` (same starts, lengths and glides).
fn third_of(notes: &[Note], tonic: usize) -> Vec<Note> {
    shifted(notes, |k| harmony_offsets(k, tonic).0)
}

fn fifth_of(notes: &[Note], tonic: usize) -> Vec<Note> {
    shifted(notes, |k| harmony_offsets(k, tonic).1)
}

fn shifted(notes: &[Note], by: impl Fn(f32) -> f32) -> Vec<Note> {
    notes.iter().filter_map(|n| u8::try_from(n.key as i32 + by(n.key as f32) as i32).ok().filter(|k| *k <= 127).map(|key| Note { key, ..*n })).collect()
}

/// `notes` played by `sound` into `n` frames, one channel; `None` when there is no sound or it makes no audio (the saws take over).
fn instrument_audio(sound: Option<&Sound>, notes: &[Note], n: usize, rate: u32, ctl: &TaskCtl) -> Result<Option<Vec<f32>>> {
    let Some(sound) = sound.filter(|_| !notes.is_empty()) else { return Ok(None) };
    let [l, r] = carrier(sound, notes, rate, n as u64, ctl)?;
    let mono: Vec<f32> = l.iter().zip(&r).map(|(a, b)| (a + b) * 0.5).collect();
    let rms = (mono.iter().map(|v| v * v).sum::<f32>() / n.max(1) as f32).sqrt();
    Ok((rms > 1e-5 && mono.iter().all(|v| v.is_finite())).then_some(mono))
}

/// `src` (`delay` samples late, `gain` loud) added to the sides: `pan` -1 = left, 1 = right (one side: no pan).
fn add(wet: &mut [Vec<f32>], src: &[f32], gain: f32, pan: f32, delay: usize) {
    let sides = wet.len();
    let theta = (pan + 1.0) * std::f32::consts::FRAC_PI_4;
    for (c, ch) in wet.iter_mut().enumerate() {
        let g = if sides == 1 { gain } else { gain * if c == 0 { theta.cos() } else { theta.sin() } * std::f32::consts::SQRT_2 };
        ch.iter_mut().skip(delay).zip(src).for_each(|(d, s)| *d += g * s);
    }
}

/// The coefficient of a one-pole low-pass at `hz` (`y += k * (x - y)`).
pub(super) fn lowpass_k(rate: u32, hz: f32) -> f32 {
    1.0 - (-std::f32::consts::TAU * hz / rate as f32).exp()
}

/// One-pole low-pass at `hz`.
fn lowpass(x: &mut [f32], rate: u32, hz: f32) {
    let a = lowpass_k(rate, hz);
    let mut y = 0.0;
    x.iter_mut().for_each(|v| {
        y += a * (*v - y);
        *v = y;
    });
}

/// Rms of `x` over the samples where `by` passes `keep`.
fn rms_where(x: &[f32], by: &[f32], keep: impl Fn(f32) -> bool) -> f32 {
    let (sum, n) = x.iter().zip(by).filter(|(_, b)| keep(**b)).fold((0.0f64, 0usize), |(s, n), (v, _)| (s + (*v as f64).powi(2), n + 1));
    if n == 0 { 0.0 } else { (sum / n as f64).sqrt() as f32 }
}

fn mean_rms(sides: &[Vec<f32>]) -> f32 {
    sides.iter().map(|c| rms_where(c, c, |_| true)).sum::<f32>() / sides.len() as f32
}

/// Soft saturation around a voice's `loud` parts (rms), so a quiet take is driven like a loud one: a sound at that level comes out as
/// loud as it went in. `amount` 0..1 (not 0).
pub(super) struct Drive {
    k: f32,
    norm: f32,
}

impl Drive {
    pub(super) fn new(amount: f32) -> Drive {
        // Peaks are about 3 times the rms.
        let k = 8.0 * amount / 3.0;
        Drive { k, norm: 1.0 / k.tanh() }
    }

    pub(super) fn tick(&self, x: f32, loud: f32) -> f32 {
        loud * (self.k * x / loud).tanh() * self.norm
    }
}

/// The compressor's detector and gain: 4 ms attack, 150 ms release on the peak, ratio 1 to 4 with `amount` above the threshold.
pub(super) struct Compressor {
    att: f32,
    rel: f32,
    slope: f32,
    env: f32,
}

impl Compressor {
    pub(super) fn new(amount: f32, rate: u32) -> Compressor {
        Compressor { att: 1.0 - (-1.0 / (0.004 * rate as f32)).exp(), rel: 1.0 - (-1.0 / (0.15 * rate as f32)).exp(), slope: Self::slope(amount), env: 0.0 }
    }

    fn slope(amount: f32) -> f32 {
        1.0 / (1.0 + 3.0 * amount) - 1.0
    }

    /// Another amount, the detector goes on.
    pub(super) fn set(&mut self, amount: f32) {
        self.slope = Self::slope(amount);
    }

    /// The gain for a sample of `peak` (all sides together) above the threshold `thr`.
    pub(super) fn gain(&mut self, peak: f32, thr: f32) -> f32 {
        self.env += (peak - self.env) * if peak > self.env { self.att } else { self.rel };
        if self.env > thr { (self.env / thr).powf(self.slope) } else { 1.0 }
    }
}

/// A feed-forward compressor on the peaks of all sides together: above `thr` the level is divided down (ratio 1 to 4 with `amount`),
/// then the loudness it lost is given back. 4 ms attack, 150 ms release.
fn compress(wet: &mut [Vec<f32>], amount: f32, thr: f32, rate: u32, ctl: &TaskCtl) -> Result<()> {
    if amount <= 0.0 || thr <= 1e-6 {
        return Ok(());
    }
    let mut comp = Compressor::new(amount, rate);
    let before: f32 = wet.iter().map(|c| rms_where(c, c, |_| true)).sum();
    for i in 0..wet[0].len() {
        if i % (1 << 16) == 0 {
            ctl.check()?;
        }
        let peak = wet.iter().map(|c| c[i].abs()).fold(0.0, f32::max);
        let g = comp.gain(peak, thr);
        wet.iter_mut().for_each(|c| c[i] *= g);
    }
    let after: f32 = wet.iter().map(|c| rms_where(c, c, |_| true)).sum();
    if after > 1e-9 {
        let g = (before / after).min(4.0);
        wet.iter_mut().flatten().for_each(|v| *v *= g);
    }
    Ok(())
}

#[cfg(test)]
#[path = "voice_tests.rs"]
pub mod tests;

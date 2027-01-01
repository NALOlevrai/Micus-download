//! The one table of sound settings. The sound panel, the preset files, the song file and the synth
//! all read it: adding or removing a knob is one line in `PARAMS` (plus its use in `synth`).

use super::gm;

/// How a value is shown (and how a knob maps to it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fmt {
    /// 0..max shown as 0..100 %.
    Percent,
    /// Shown as ms, or seconds from 1 s. The slider is not linear: short times get more room.
    Ms,
    /// A whole number of semitones.
    Semitones,
    /// A multiple of the note's frequency, by halves.
    Times,
    /// One of a list, a whole number (the instrument): drawn as a button that opens the list, never as a knob.
    Choice,
    /// A MIDI key, shown as a note name (the sample's root key).
    Key,
    /// A whole number of octaves, shown with its sign.
    Octave,
    /// Off or on (0 or 1).
    Toggle,
    /// A whole number the sound panel never shows: the sample's id (see `sample`).
    Id,
    /// 0..1, set on the sample's waveform (its Start and End), not by a knob.
    Marker,
}

#[derive(Clone, Copy, Debug)]
pub struct Param {
    /// Key in preset files and songs.
    pub id: &'static str,
    pub label: &'static str,
    /// `Source` is the sample's own rows; the knob groups and their order are `LAYOUT` in the sound panel.
    pub section: &'static str,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub fmt: Fmt,
    /// Drawn from the centre.
    pub bipolar: bool,
}

const NOTE_NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];

const fn p(id: &'static str, label: &'static str, section: &'static str, min: f32, max: f32, default: f32, fmt: Fmt) -> Param {
    Param { id, label, section, min, max, default, fmt, bipolar: false }
}

const fn bi(id: &'static str, label: &'static str, section: &'static str, min: f32, max: f32, default: f32, fmt: Fmt) -> Param {
    Param { bipolar: true, ..p(id, label, section, min, max, default, fmt) }
}

/// Every sound setting, in panel order.
pub const PARAMS: &[Param] = &[
    p("instrument", "Instrument", "Source", 0.0, gm::LAST as f32, 0.0, Fmt::Choice),
    p("sample", "Sample", "Source", 0.0, 16_777_215.0, 0.0, Fmt::Id),
    p("root", "Root", "Source", 0.0, 127.0, 60.0, Fmt::Key),
    p("loop", "Loop", "Source", 0.0, 1.0, 0.0, Fmt::Toggle),
    p("sstart", "Start", "Source", 0.0, 1.0, 0.0, Fmt::Marker),
    p("send", "End", "Source", 0.0, 1.0, 1.0, Fmt::Marker),
    p("volume", "Volume", "Main", 0.0, 1.0, 0.5, Fmt::Percent),
    p("brightness", "Brightness", "Main", 0.0, 1.0, 0.8, Fmt::Percent),
    p("resonance", "Resonance", "Main", 0.0, 1.0, 0.1, Fmt::Percent),
    p("attack", "Attack", "Main", 1.0, 3000.0, 5.0, Fmt::Ms),
    p("release", "Release", "Main", 5.0, 6000.0, 250.0, Fmt::Ms),
    p("reverb", "Reverb", "Main", 0.0, 1.0, 0.0, Fmt::Percent),
    bi("octave", "Pitch", "Main", -2.0, 2.0, 0.0, Fmt::Octave),
    // Sine, triangle, saw, square (1), then a pulse that gets thinner.
    p("shape", "Shape", "Sound", 0.0, 4.0 / 3.0, 0.4, Fmt::Percent),
    p("metal", "Metal", "Sound", 0.0, 1.0, 0.0, Fmt::Percent),
    p("ratio", "Metal pitch", "Sound", 1.0, 8.0, 3.5, Fmt::Times),
    p("noise", "Noise", "Sound", 0.0, 1.0, 0.0, Fmt::Percent),
    p("unison", "Unison", "Sound", 0.0, 1.0, 0.0, Fmt::Percent),
    p("width", "Width", "Sound", 0.0, 1.0, 0.0, Fmt::Percent),
    p("sub", "Sub", "Sound", 0.0, 1.0, 0.0, Fmt::Percent),
    p("vowel", "Vowel", "Sound", 0.0, 1.0, 0.0, Fmt::Percent),
    p("decay", "Decay", "Envelope", 5.0, 4000.0, 400.0, Fmt::Ms),
    p("sustain", "Sustain", "Envelope", 0.0, 1.0, 0.6, Fmt::Percent),
    bi("movement", "Follow", "Movement", -1.0, 1.0, 0.0, Fmt::Percent),
    p("vibrato", "Vibrato", "Movement", 0.0, 1.0, 0.0, Fmt::Percent),
    p("tremolo", "Tremolo", "Movement", 0.0, 1.0, 0.0, Fmt::Percent),
    p("glide", "Glide", "Movement", 0.0, 1000.0, 0.0, Fmt::Ms),
    bi("bend", "Bend", "Movement", -24.0, 24.0, 0.0, Fmt::Semitones),
    p("fenv", "Snap", "Movement", 0.0, 1.0, 0.0, Fmt::Percent),
    p("bloom", "Bloom", "Movement", 0.0, 1.0, 0.0, Fmt::Percent),
    p("drive", "Drive", "Effects", 0.0, 1.0, 0.0, Fmt::Percent),
    p("echo", "Echo", "Effects", 0.0, 1.0, 0.0, Fmt::Percent),
    p("chorus", "Chorus", "Effects", 0.0, 1.0, 0.0, Fmt::Percent),
    p("clarity", "Clarity", "Effects", 0.0, 1.0, 0.0, Fmt::Percent),
    // No knob: the track has a Pan, and the pulse is the end of Shape. A sound made with them keeps them until Reset.
    bi("pan", "Pan", "Old", -1.0, 1.0, 0.0, Fmt::Percent),
    p("pulse", "Pulse", "Old", 0.0, 1.0, 0.0, Fmt::Percent),
];

pub const N: usize = PARAMS.len();

/// Position of `id` in `PARAMS`, found when the program is compiled: a removed setting that the synth still uses does not build.
pub const fn index(id: &str) -> usize {
    let mut i = 0;
    while i < N {
        let (a, b) = (PARAMS[i].id.as_bytes(), id.as_bytes());
        if a.len() == b.len() {
            let mut j = 0;
            while j < a.len() && a[j] == b[j] {
                j += 1;
            }
            if j == a.len() {
                return i;
            }
        }
        i += 1;
    }
    panic!("no such sound setting");
}

impl Param {
    pub fn clamp(&self, v: f32) -> f32 {
        match v.is_finite() {
            true if self.step() > 0.0 => ((v / self.step()).round() * self.step()).clamp(self.min, self.max),
            true => v.clamp(self.min, self.max),
            false => self.default,
        }
    }

    /// Between two values of a setting that moves by steps, else 0.
    pub fn step(&self) -> f32 {
        match self.fmt {
            Fmt::Choice | Fmt::Key | Fmt::Octave | Fmt::Toggle | Fmt::Id | Fmt::Semitones => 1.0,
            Fmt::Times => 0.5,
            _ => 0.0,
        }
    }

    /// Low values get more room on the knob where most of the change is there: the value goes by this power of the position.
    fn power(&self) -> i32 {
        match self.id {
            _ if self.fmt == Fmt::Ms => 3,
            "sustain" | "drive" | "sub" => 2,
            _ => 1,
        }
    }

    /// Slider position 0..1 for value `v`.
    pub fn to_pos(&self, v: f32) -> f32 {
        let t = (v - self.min) / (self.max - self.min);
        let t = t.clamp(0.0, 1.0);
        match self.power() {
            3 => t.cbrt(),
            2 => t.sqrt(),
            _ => t,
        }
    }

    pub fn from_pos(&self, t: f32) -> f32 {
        self.min + t.clamp(0.0, 1.0).powi(self.power()) * (self.max - self.min)
    }

    /// "40%", "+30%", "120 ms", "1.2 s", "+12 st", "x3.5".
    pub fn show(&self, v: f32) -> String {
        match self.fmt {
            Fmt::Percent if self.bipolar => format!("{:+.0}%", v * 100.0),
            Fmt::Percent => format!("{:.0}%", v / self.max * 100.0),
            Fmt::Times => format!("x{v}"),
            Fmt::Ms if v >= 1000.0 => format!("{:.1} s", v / 1000.0),
            Fmt::Ms => format!("{v:.0} ms"),
            Fmt::Semitones => format!("{v:+.0} st"),
            Fmt::Choice => gm::name(v).to_string(),
            Fmt::Key => format!("{}{}", NOTE_NAMES[v as usize % 12], v as i32 / 12 - 1),
            Fmt::Octave if v.round() == 0.0 => "0".to_string(),
            Fmt::Octave => format!("{:+.0} oct", v.round()),
            Fmt::Toggle => if v > 0.5 { "On" } else { "Off" }.to_string(),
            Fmt::Id | Fmt::Marker => format!("{v}"),
        }
    }

    /// True when the panel draws a row for it (the sample's id and markers have their own place).
    pub fn has_row(&self) -> bool {
        !matches!(self.fmt, Fmt::Id | Fmt::Marker)
    }
}

/// What picking an instrument or a sample leaves as it is: loudness, motion and effects.
const KEPT: [&str; 8] = ["volume", "vibrato", "tremolo", "glide", "drive", "echo", "chorus", "reverb"];

/// One value per setting. `Copy` and fixed size: it goes to the audio thread without allocating.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sound(pub [f32; N]);

impl Default for Sound {
    fn default() -> Self {
        Sound(std::array::from_fn(|i| PARAMS[i].default))
    }
}

impl Sound {
    /// The instrument: 0 for the synth, else see `gm`.
    pub fn instrument(&self) -> u8 {
        self.0[index("instrument")] as u8
    }

    /// The id of the sample (see `sample`): 0 when the sound is the synth or a recorded instrument.
    pub fn sample(&self) -> u32 {
        self.0[index("sample")] as u32
    }

    pub fn set(&mut self, i: usize, v: f32) {
        self.0[i] = PARAMS[i].clamp(v);
    }

    /// True when moving `p` up changes nothing now: Decay with Sustain at 100 %, no Snap and no Bend, Follow and (on a recording) Resonance
    /// with the filter wide open, Snap and Bloom with it wide open, Shape, Metal, Unison and Sub on a recording, Width with no Unison, Metal pitch with no Metal. The panel draws such a knob dim; it still turns.
    pub fn idle(&self, p: &Param) -> bool {
        let v = |id| self.0[index(id)];
        let recorded = self.instrument() != 0 || self.sample() > 0;
        let open = v("brightness") >= 0.99 && v("movement") >= 0.0;
        match p.id {
            "shape" | "metal" | "unison" | "sub" => recorded,
            // Each key of a drum kit is another drum: it is not moved.
            "octave" => self.instrument() == super::gm::KIT,
            "width" => recorded || v("unison") <= 0.0,
            "ratio" => recorded || v("metal") <= 0.0,
            "decay" => v("sustain") >= 0.995 && v("fenv") <= 0.0 && v("bend") == 0.0,
            "fenv" | "bloom" => v("brightness") >= 0.99,
            "movement" => open,
            "resonance" => recorded && open,
            _ => false,
        }
    }

    /// What picking the raw instrument `slot` in the list of sounds does: every setting goes neutral except `KEPT`.
    /// A recorded instrument gets Brightness 100 %, Movement 0, no Noise, the fastest Attack, Sustain 100 % and its own Release;
    /// the synth gets the table defaults back.
    pub fn pick_instrument(&mut self, slot: u8) {
        for (i, p) in PARAMS.iter().enumerate().filter(|(_, p)| !KEPT.contains(&p.id)) {
            self.0[i] = p.default;
        }
        self.set(index("instrument"), slot as f32);
        if slot != 0 {
            self.recorded(gm::release_ms(slot));
        }
    }

    /// Every setting back to its default; the source (instrument, sample, root, loop, markers) stays, and a recording plays as it is again.
    pub fn reset(&mut self) {
        for (i, p) in PARAMS.iter().enumerate().filter(|(_, p)| p.section != "Source") {
            self.0[i] = p.default;
        }
        match (self.instrument(), self.sample()) {
            (_, id) if id > 0 => self.recorded(250.0),
            (0, _) => {}
            (slot, _) => self.recorded(gm::release_ms(slot)),
        }
    }

    /// The knobs (everything but the Source rows) take their value from `from`; the source stays.
    pub fn reset_knobs_to(&mut self, from: &Sound) {
        for (i, _) in PARAMS.iter().enumerate().filter(|(_, p)| p.section != "Source") {
            self.0[i] = from.0[i];
        }
    }

    /// A recording plays as it is: the filter wide open, no envelope movement, its own release.
    fn recorded(&mut self, release_ms: f32) {
        let (b, m, a, s, r) = (index("brightness"), index("movement"), index("attack"), index("sustain"), index("release"));
        self.set(b, 1.0);
        self.set(m, 0.0);
        self.set(a, PARAMS[a].min);
        self.set(s, 1.0);
        self.set(r, release_ms);
    }

    /// The sound plays the sample `id`: Source, Filter and Envelope go as for a recorded instrument, Volume, Motion and Effects stay.
    pub fn pick_sample(&mut self, id: u32) {
        self.pick_instrument(0);
        self.set(index("sample"), id as f32);
        self.recorded(250.0);
    }

    /// Takes `(id, value)` pairs: missing ids keep their default, values are clamped. Returns the unknown ids.
    pub fn from_pairs<'a>(pairs: impl IntoIterator<Item = (&'a str, f32)>) -> (Sound, Vec<String>) {
        let (mut s, mut unknown) = (Sound::default(), Vec::new());
        for (id, v) in pairs {
            match PARAMS.iter().position(|p| p.id == id) {
                Some(i) => s.set(i, v),
                None => unknown.push(id.to_string()),
            }
        }
        // A square made thinner is the end of Shape now: the same sound.
        let (shape, pulse) = (index("shape"), index("pulse"));
        if s.0[pulse] > 0.0 && s.0[shape] >= 1.0 {
            s.set(shape, 1.0 + s.0[pulse] / 3.0);
            s.set(pulse, 0.0);
        }
        (s, unknown)
    }

    /// True when a setting is not the same as in `other` (a preset file keeps three decimals, so smaller steps do not count).
    pub fn differs(&self, other: &Sound) -> bool {
        self.0.iter().zip(other.0).any(|(a, b)| (a - b).abs() > 0.0015)
    }

    pub fn pairs(&self) -> impl Iterator<Item = (&'static str, f32)> + '_ {
        PARAMS.iter().zip(self.0).map(|(p, v)| (p.id, v))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_is_consistent() {
        for p in PARAMS {
            assert!(p.min < p.max && (p.min..=p.max).contains(&p.default), "{}", p.id);
            assert_eq!(PARAMS[index(p.id)].id, p.id, "ids are unique");
            assert!((p.from_pos(p.to_pos(p.default)) - p.default).abs() < 1e-3 * (p.max - p.min), "{}", p.id);
        }
    }

    #[test]
    fn pairs_clamp_default_and_report_unknown() {
        let (s, unknown) = Sound::from_pairs([("shape", 7.0), ("ratio", 2.8), ("bend", -30.4), ("attack", -3.0), ("nope", 1.0), ("reverb", f32::NAN)]);
        assert_eq!(s.0[index("shape")], PARAMS[index("shape")].max);
        assert_eq!((s.0[index("ratio")], s.0[index("bend")]), (3.0, -24.0), "by its steps");
        let (old, _) = Sound::from_pairs([("shape", 1.0), ("pulse", 0.7)]);
        assert_eq!(old, Sound::from_pairs([("shape", 1.0 + 0.7 / 3.0)]).0, "a thin square is at the end of Shape");
        let (old, _) = Sound::from_pairs([("shape", 0.9), ("pulse", 0.7)]);
        assert_eq!((old.0[index("shape")], old.0[index("pulse")]), (0.9, 0.7), "part saw: kept as it is");
        assert_eq!(s.0[index("attack")], 1.0);
        assert_eq!(s.0[index("reverb")], 0.0);
        assert_eq!(s.0[index("sustain")], PARAMS[index("sustain")].default);
        assert_eq!(unknown, ["nope"]);
        assert_eq!(Param::show(&PARAMS[index("movement")], 0.3), "+30%");
        assert_eq!(Param::show(&PARAMS[index("release")], 1500.0), "1.5 s");
    }
}

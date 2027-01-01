//! The gamepad as an instrument: chords on the left stick, the melody on the right one, a bass note under them.
//! Pure logic (no clock, no Windows): `Player::step` takes the pad as it is now and gives the notes that change.
//! The feel numbers are the ones NALO tried in `prototype/gamepad.html`.

use super::{late_levels, line_levels, NoteEvent, Sound, LATE_TENTHS, LINE_TOP};
use crate::core::model::TEMPO;

/// The pad at one moment. Sticks go -1..1 with y pointing down, triggers 0..1, buttons are XInput's bits.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pad {
    pub left: (f32, f32),
    pub right: (f32, f32),
    pub lt: f32,
    pub rt: f32,
    pub buttons: u16,
}

pub const UP: u16 = 0x0001;
pub const DOWN: u16 = 0x0002;
pub const LEFT: u16 = 0x0004;
pub const RIGHT: u16 = 0x0008;
pub const MENU: u16 = 0x0010;
pub const VIEW: u16 = 0x0020;
pub const L3: u16 = 0x0040;
pub const R3: u16 = 0x0080;
pub const LB: u16 = 0x0100;
pub const RB: u16 = 0x0200;
pub const A: u16 = 0x1000;
pub const B: u16 = 0x2000;
pub const X: u16 = 0x4000;
pub const Y: u16 = 0x8000;

impl Pad {
    /// This pad with `mouse` (what is pressed on the drawn one) on top.
    pub fn with(self, mouse: Pad) -> Pad {
        let stick = |a, b| if b == (0.0, 0.0) { a } else { b };
        Pad { left: stick(self.left, mouse.left), right: stick(self.right, mouse.right), lt: self.lt.max(mouse.lt), rt: self.rt.max(mouse.rt), buttons: self.buttons | mouse.buttons }
    }
}

// Feel. Stick travel where a note starts and stops, and where the speed of a push is measured from.
const ON: f32 = 0.45;
pub const OFF: f32 = 0.25;
pub const TOUCH: f32 = 0.15;
/// Time from `TOUCH` to `ON` that gives velocity 127, and the one that gives `VEL_MIN`.
const FAST_MS: f64 = 12.0;
const SLOW_MS: f64 = 180.0;
const VEL_MIN: u8 = 35;
const VEL_BUTTON: u8 = 96;
const VEL_ARP: u8 = 127;
const VEL_BASS: u8 = 110;
/// The walking bass at most: up to there its higher notes lie under the melody too (`FRONT_VELOCITY`), which gives nothing up for them.
const VEL_WALK: u8 = 80;
const VEL_SHARP: u8 = 127;
/// Degrees past its edge before a place is left.
const STICKY: f32 = 8.0;
/// A turn this soon after an attack is a bad aim: it jumps instead of sliding.
const REPAIR_MS: f64 = 40.0;
/// A turned chord stick changes the chord once the thumb slows down on its new place (under `STEADY`: stick travel per ms, one place
/// in about 110 ms), after this long at most: the places a fast turn crosses stay silent.
const SETTLE_MS: f64 = 50.0;
const STEADY: f32 = 0.007;
/// How far back a look goes to see which way, and how fast, the thumb is turning: wider than the gap between two reports of a pad.
const TURNING_MS: f64 = 16.0;
/// Just after a release the opposite side is the stick springing back, unless pushed past `SPRING_PUSH`.
const SPRING_MS: f64 = 60.0;
const SPRING_PUSH: f32 = 0.7;
const OPPOSITE_DEG: f32 = 120.0;
/// Sharp: the least time between a strike and the one of a turn. A fast sweep skips places on its way, never the one it stops on.
const SHARP_GAP_MS: f64 = 24.0;
const SLIDE_MS: u8 = 45;
/// Of the chord and its bass: they start a moment after the thumb, and are on pitch as soon as the melody.
const CHORD_SLIDE_MS: u8 = 20;
/// A step of the cascade never slides. When the chord, or the drawing, moves it, it is struck again at its new place, this long at least after
/// the strike before and before the next one: closer than that two strikes are a stutter.
const ARP_GAP_MS: f64 = 50.0;
/// The one it takes the place of is gone in this time; with Soft the new one comes in over the same.
const ARP_FADE_MS: u8 = 40;
/// Soft: how long a note glides to the next, and how long one takes to come in from silence.
const SOFT_SLIDE_MS: u8 = 200;
const SOFT_IN_MS: u8 = 150;
/// Travel of a trigger where the bend starts and where it is whole: a worn one does not rest at 0 nor reach 1.
const TRIGGER: (f32, f32) = (0.06, 0.96);
/// A lock turned on this soon after a release still catches the notes.
const CATCH_MS: f64 = 300.0;
/// A column of the cascade at `TEMPO`: a quarter of a beat.
const ARP_MS: f64 = 125.0;
/// The cascade as it is drawn: `COLS` columns of `ARP_MS`, over and over. A digit is a note that starts there, by its height (0..3: the
/// chord's notes from the lowest, 3..6 the same an octave above), `-` the note before going on, `.` silence.
pub const COLS: usize = 8;
pub const HEIGHTS: u8 = 6;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    cols: [u8; COLS],
    /// Long and short columns by turns (%): at 100, 2/3 and 1/3 of two.
    pub swing: u8,
}

impl Grid {
    const fn even(cols: &[u8; COLS]) -> Self {
        Grid { cols: *cols, swing: 0 }
    }

    /// As the settings keep it.
    pub fn text(&self) -> String {
        let cols = String::from_utf8_lossy(&self.cols);
        match self.swing {
            0 => cols.into(),
            100 => format!("{cols} swing"),
            n => format!("{cols} swing {n}"),
        }
    }

    pub fn read(text: &str) -> Option<Self> {
        let (cols, swing) = match text.split_once(" swing") {
            None => (text, 0),
            Some((cols, "")) => (cols, 100),
            Some((cols, n)) => (cols, n.strip_prefix(' ')?.parse().ok().filter(|n| (1..100).contains(n))?),
        };
        let cols: [u8; COLS] = cols.as_bytes().try_into().ok()?;
        let tail = |i: usize| i > 0 && cols[i - 1] != b'.';
        cols.iter().enumerate().all(|(i, c)| matches!(c, b'0'..=b'5' | b'.') || *c == b'-' && tail(i)).then_some(Grid { cols, swing })
    }

    /// Where column `c` starts, in columns (`COLS`: the end).
    pub fn start(&self, c: usize) -> f64 {
        c as f64 + if c % 2 == 1 { self.swing as f64 / 300.0 } else { 0.0 }
    }

    /// The note that sounds in column `c`: where it starts, and its height.
    pub fn note(&self, c: usize) -> Option<(usize, u8)> {
        let from = (0..=c).rev().find(|i| self.cols[*i] != b'-')?;
        (self.cols[from] != b'.').then(|| (from, self.cols[from] - b'0'))
    }

    /// The column after the note (or the silence) of column `c`.
    pub fn end(&self, c: usize) -> usize {
        (c + 1..COLS).find(|i| self.cols[*i] != b'-').unwrap_or(COLS)
    }

    /// The notes, each with where it ends.
    pub fn notes(&self) -> impl Iterator<Item = (usize, usize, u8)> + '_ {
        (0..COLS).filter_map(|c| self.note(c).filter(|n| n.0 == c).map(|n| (c, self.end(c), n.1)))
    }

    /// Where a bass plays under it: the first column, then the notes that stand out, the strongest first and `WALK_GAP` apart. One does by falling
    /// on a beat, by the wait after it, or by turning the tune on a half beat. `None`: too few to make a rhythm.
    fn strong(&self) -> Option<[bool; COLS]> {
        let notes: Vec<_> = self.notes().collect();
        let n = notes.len();
        let mut marks: Vec<(usize, usize, usize)> = (0..n).map(|i| {
            let ((_, _, before), (c, _, h), (next, _, after)) = (notes[(i + n - 1) % n], notes[i], notes[(i + 1) % n]);
            let beat = [2, 0, 1, 0][c % 4];
            let turns = before.cmp(&h) == after.cmp(&h) && before != h;
            (2 * ((next + COLS - c - 1) % COLS) + beat + turns as usize, beat, c)
        }).filter(|m| m.0 >= 2).collect();
        marks.sort_unstable_by_key(|&(weight, beat, c)| (std::cmp::Reverse((weight, beat)), c));
        let mut places = [false; COLS];
        places[0] = true;
        for (_, _, c) in marks {
            // Around the end too: the drawing starts again.
            places[c] |= (0..COLS).filter(|p| places[*p]).all(|p| p.abs_diff(c).min(COLS - p.abs_diff(c)) >= WALK_GAP);
        }
        (n > 1 && places[1..].contains(&true)).then_some(places)
    }

    /// A note at height `h` in column `c`: the one that starts there moves, one that only goes on there ends before it.
    pub fn put(&mut self, c: usize, h: u8) {
        if self.cols[c] == b'-' {
            self.remove(c);
        }
        self.cols[c] = b'0' + h.min(HEIGHTS - 1);
    }

    /// Silence from column `c` to the end of its note.
    pub fn remove(&mut self, c: usize) {
        let end = self.end(c);
        self.cols[c..end].fill(b'.');
    }

    /// The note that starts in column `c` lasts until column `end`, or until the next note.
    pub fn stretch(&mut self, c: usize, end: usize) {
        if self.note(c).is_some_and(|n| n.0 == c) {
            let next = (c + 1..COLS).find(|i| self.cols[*i].is_ascii_digit()).unwrap_or(COLS);
            self.cols[c + 1..next].fill(b'.');
            self.cols[c + 1..end.clamp(c + 1, next)].fill(b'-');
        }
    }
}

/// The drawings to start from, in the order two quick presses on X go through.
pub const PRESETS: [(&str, Grid); 11] = [
    ("Up and down", Grid::even(b"01234321")),
    ("Up", Grid::even(b"01232345")),
    ("Low and high", Grid::even(b"03040504")),
    ("Zigzag", Grid::even(b"02132435")),
    ("Gallop", Grid::even(b"0-123-45")),
    ("Offbeat", Grid::even(b"0-31-425")),
    ("Swing", Grid { cols: *b"01234321", swing: 100 }),
    ("Falling", Grid::even(b"54324321")),
    ("Rolling", Grid::even(b"02123212")),
    ("Raindrops", Grid::even(b"0.4..53-")),
    ("Heartbeat", Grid::even(b"00.400.5")),
];
/// The entry after them: the user's own drawing.
pub const MINE: &str = "Mine";
/// How long a note sounds, in % of its drawing (100: it touches the next one).
pub const LENGTHS: (i32, i32) = (5, 100);
/// The balance of the two sticks: to the left the chord, its bass and the arpeggio over the melody, to the right the melody over them.
pub const BALANCES: (i32, i32) = (-100, 100);
/// The bass of the gamepad, plain or walking, in % of its level.
pub const BASSES: (i32, i32) = (0, 200);
/// The melody in the middle (-3.7 dB; the left stick's side is whole), and what the side turned away from loses (dB) at half way and at the end.
const LEAD_LEVEL: f32 = 0.65;
const LOSS: (f32, f32) = (6.0, 20.0);

/// The tempo of a cascade at `speed` %, as it ran up to v1.15.
pub fn tempo_of(speed: i32) -> f32 {
    TEMPO * speed.clamp(50, 200) as f32 / 100.0
}

/// How the cascade runs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ArpStyle {
    /// An index of `PRESETS`, or the one after them: `mine`.
    pub preset: u8,
    pub mine: Option<Grid>,
    /// %.
    pub length: i32,
    pub balance: i32,
    /// %.
    pub bass: i32,
    /// The preset `mine` was drawn on and the drawing it took the place of: both are back once the preset is as it was. Not saved.
    pub before: Option<(u8, Option<Grid>)>,
}

impl Default for ArpStyle {
    fn default() -> Self {
        ArpStyle { preset: 0, mine: None, length: 100, balance: 0, bass: 100, before: None }
    }
}

impl ArpStyle {
    /// The saved choices. What does not exist is the first preset.
    pub fn of(s: &crate::core::settings::Settings) -> Self {
        Self::read(&s.pad_preset, &s.pad_mine, s.pad_length, s.pad_balance, s.pad_bass)
    }

    /// From a file: the preset's name and the text of `mine`.
    pub fn read(preset: &str, mine: &str, length: i32, balance: i32, bass: i32) -> Self {
        let a = ArpStyle { mine: Grid::read(mine), length, balance, bass, ..Default::default() };
        ArpStyle { preset: a.names().position(|n| n == preset).unwrap_or(0) as u8, ..a }.checked()
    }

    fn checked(self) -> Self {
        let preset = if (self.preset as usize) < self.names().count() { self.preset } else { 0 };
        ArpStyle { preset, length: self.length.clamp(LENGTHS.0, LENGTHS.1), balance: self.balance.clamp(BALANCES.0, BALANCES.1), bass: self.bass.clamp(BASSES.0, BASSES.1), ..self }
    }

    /// How much of its level a note of the melody, or of the left stick, sounds at. No side is ever above its level in the middle.
    pub(super) fn level(&self, melody: bool) -> f32 {
        let away = (if melody { -self.balance } else { self.balance }).max(0) as f32 / 100.0;
        let (half, end) = LOSS;
        let db = away * (4.0 * half - end + away * (2.0 * end - 4.0 * half));
        (if melody { LEAD_LEVEL } else { 1.0 }) * 10f32.powf(-db / 20.0)
    }

    /// Kept for the next new song. A song without a drawing leaves the last one there.
    pub fn save(&self, s: &mut crate::core::settings::Settings) {
        s.pad_preset = self.name().into();
        if let Some(g) = self.mine {
            s.pad_mine = g.text();
        }
        (s.pad_length, s.pad_balance, s.pad_bass) = (self.length, self.balance, self.bass);
    }

    /// The list: the presets, then the user's own drawing if there is one.
    pub fn names(&self) -> impl Iterator<Item = &'static str> {
        PRESETS.iter().map(|p| p.0).chain(self.mine.map(|_| MINE))
    }

    pub fn name(&self) -> &'static str {
        PRESETS.get(self.preset as usize).map_or(MINE, |p| p.0)
    }

    /// The drawing of entry `i`.
    pub fn grid_of(&self, i: usize) -> Grid {
        PRESETS.get(i).map(|p| p.1).or(self.mine).unwrap_or(PRESETS[0].1)
    }

    pub fn grid(&self) -> Grid {
        self.grid_of(self.preset as usize)
    }

    pub fn pick(&mut self, i: usize) {
        (self.preset, self.before) = (i as u8, None);
    }

    /// The swing the drawing had before a hand changed it.
    pub fn own_swing(&self) -> u8 {
        self.grid_of(self.before.map_or(self.preset, |b| b.0) as usize).swing * (self.before.is_some() || (self.preset as usize) < PRESETS.len()) as u8
    }

    /// The drawing changed by hand. A preset never changes: the drawing becomes `mine`.
    pub fn draw(&mut self, grid: Grid) {
        if grid == self.grid() {
            return;
        }
        if (self.preset as usize) < PRESETS.len() {
            self.before = Some((self.preset, self.mine));
        }
        (self.preset, self.mine) = match self.before {
            Some((preset, mine)) if PRESETS[preset as usize].1 == grid => (preset, mine),
            _ => (PRESETS.len() as u8, Some(grid)),
        };
    }
}

/// A press on X shorter than this leaves it on, until the next press.
const SHORT_MS: f64 = 250.0;
/// A second press on X this soon after the one before is the next drawing of the list.
const DOUBLE_MS: f64 = 300.0;
/// The shortest drop: a quick tap still dives a few semitones.
const DROP_MS: f64 = 120.0;
/// A on: the least columns (see `Grid`) between two notes of the bass line, half a beat: closer, the lows are mud; further, the 3-3-2 of a
/// syncopated drawing is lost.
const WALK_GAP: usize = 2;
/// How long a note of it dies away under the next: a bowed sound takes that long to come in, a long release would pile up.
const WALK_FADE_MS: u16 = 400;
/// The keys it plays: from the lowest `bass_key` to an octave over the highest.
const WALK_KEYS: (u8, usize) = (31, 24);

/// How loud each key of the line of A is played on a sound (see `line_levels`), and how much louder by the length of its notes (see `late_levels`).
pub type WalkLevels = ([f32; WALK_KEYS.1], [f32; LATE_TENTHS]);

pub fn walk_levels(s: &Sound) -> WalkLevels {
    let keys = line_levels(s, WALK_KEYS.0);
    (keys, late_levels(s, |key| keys[(key - WALK_KEYS.0) as usize]))
}

/// B on: the silence that ends a phrase, past the wait of a lock that catches it. A phrase with breaths in it is waited for `BREATH` times the longest,
/// up to the second value.
const ANSWER_MS: (f64, f64) = (350.0, 600.0);
const BREATH: f64 = 1.5;
/// The most an answer plays: the last notes, and the last ms.
const ANSWER_NOTES: usize = 8;
const ANSWER_MAX_MS: f64 = 4000.0;
/// An answer is half (-6 dB) as loud as the melody, an octave over it; under it when the top of the ring would pass this key.
const ANSWER_LEVEL: f32 = 0.5;
const ANSWER_TOP: u8 = 110;

/// A direction of the D-pad held down steps again after the first of these times (ms), then each time the second one has passed.
const REPEAT_MS: (f64, f64) = (350.0, 110.0);
const CROSS: [u16; 4] = [UP, DOWN, LEFT, RIGHT];

/// The scales of a song (0: every note), and its keys: the note a scale starts on.
pub const SCALES: [&str; 5] = ["All notes", "Major", "Minor", "Pentatonic", "Blues"];
pub const KEYS: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
const MAJOR: &[i32] = &[0, 2, 4, 5, 7, 9, 11];
const MINOR: &[i32] = &[0, 2, 3, 5, 7, 8, 10];
/// Of each scale after All notes: its notes, the scale its chords are made of, the five notes of the melody ring.
const STEPS: [(&[i32], &[i32], &[i32]); 4] = [
    (MAJOR, MAJOR, &[0, 2, 4, 7, 9]),
    (MINOR, MINOR, &[0, 3, 5, 7, 10]),
    (&[0, 2, 4, 7, 9], MAJOR, &[0, 2, 4, 7, 9]),
    (&[0, 3, 5, 6, 7, 10], MINOR, &[0, 3, 5, 7, 10]),
];
/// The notes of a song's `scale`, in semitones above its key; `None` for All notes.
pub fn scale_steps(scale: u8) -> Option<&'static [i32]> {
    Some(STEPS.get((scale as usize).checked_sub(1)?)?.0)
}

/// The notes of `scale` started on `key`, one bit per semitone above C; 0 for All notes.
pub fn scale_bits(scale: u8, key: u8) -> u16 {
    scale_steps(scale).unwrap_or_default().iter().fold(0, |bits, s| bits | 1 << ((s + key as i32) % 12))
}

/// The scale and the key of these notes: a minor scale reads as the major one that has the same.
pub fn scale_of(bits: u16) -> Option<(u8, u8)> {
    (1..SCALES.len() as u8).flat_map(|s| (0..12).map(move |k| (s, k))).find(|(s, k)| scale_bits(*s, *k) == bits)
}

/// Octaves the D-pad can go down and up.
pub const OCTAVES: i32 = 2;
/// Places around a ring: 0 at the bottom, rising clockwise.
pub const PLACES: u8 = 8;

fn degree(steps: &[i32], i: i32) -> i32 {
    let n = steps.len() as i32;
    steps[i.rem_euclid(n) as usize] + 12 * i.div_euclid(n)
}

/// Semitones above the key of the triad on ring place `i`, rising from its root.
pub(super) fn chord_steps(scale: u8, i: u8) -> [i32; 3] {
    let (steps, parent, melody) = STEPS[scale as usize];
    // A scale with a note outside the parent (the blue note, no root of a chord) has its melody notes for roots.
    let roots = if steps.iter().all(|s| parent.contains(s)) { steps } else { melody };
    let (root, up) = (degree(roots, i as i32), |d| degree(parent, d));
    let d = (0..).take_while(|d| up(*d) <= root).last().unwrap_or(0);
    let mut c = [up(d), up(d + 2), up(d + 4)];
    // A diminished chord sounds wrong to most ears: its fifth goes one step up.
    if c[1] - c[0] == 3 && c[2] - c[0] == 6 {
        c[2] = up(d + 5);
    }
    c
}

/// A note one semitone above a chord note is the only thing that sounds wrong over a chord of the key.
fn rubs(scale: u8, chord: u8, step: i32) -> bool {
    let pcs = chord_steps(scale, chord).map(|s| s % 12);
    !pcs.contains(&step.rem_euclid(12)) && pcs.contains(&(step - 1).rem_euclid(12))
}

/// The melody ring: always the same five notes of the key; one that rubs the chord drops onto the chord note just below.
pub(super) fn melody_step(scale: u8, chord: u8, i: u8) -> i32 {
    let s = degree(STEPS[scale as usize].2, i as i32);
    if rubs(scale, chord, s) { s - 1 } else { s }
}

/// A note of the scale, no blue note, that does not rub the chord.
fn fits(scale: u8, chord: u8, step: i32) -> bool {
    let (steps, parent, _) = STEPS[scale as usize];
    [steps, parent].iter().all(|x| x.contains(&step.rem_euclid(12))) && !rubs(scale, chord, step)
}

/// The scale note next to `step`, below or above (`by`).
fn neighbour(scale: u8, chord: u8, step: i32, by: i32) -> i32 {
    (1..12).map(|d| step + d * by).find(|s| fits(scale, chord, *s)).unwrap_or(step)
}

/// How far a trigger is pressed, 0..1.
fn pressure(v: f32) -> f32 {
    ((v - TRIGGER.0) / (TRIGGER.1 - TRIGGER.0)).clamp(0.0, 1.0)
}

/// The note `key` nearest to middle C, so every key sits in the same register.
pub(super) fn root(key: u8) -> i32 {
    60 + key as i32 - if key > 6 { 12 } else { 0 }
}

/// The bass note (G1..F#2) of a chord whose root is `root`, in any octave.
pub(super) fn bass_key(root: i32) -> u8 {
    (31 + (root - 31).rem_euclid(12)) as u8
}

/// The three notes of the pitch classes `pcs` around `mid` that move the least from the chord `from`.
pub(super) fn voicing(pcs: [i32; 3], mid: i32, from: Option<[i32; 3]>) -> [i32; 3] {
    let cost = |v: &[i32; 3]| {
        let moved: i32 = from.map_or(0, |f| v.iter().zip(f).map(|(a, b)| (a - b).abs()).sum());
        moved as f32 + 1.5 * (v.iter().sum::<i32>() as f32 / 3.0 - mid as f32).abs()
    };
    (mid - 14..=mid + 8)
        .filter(|low| pcs.contains(&(low % 12)))
        .map(|low| {
            let mut up = (low..).filter(|k| pcs.contains(&(k % 12)));
            [(); 3].map(|()| up.next().unwrap_or(low))
        })
        .min_by(|a, b| cost(a).total_cmp(&cost(b)))
        .unwrap_or([60, 64, 67])
}

/// Degrees from `b` to `a`, the short way.
fn turned(a: f32, b: f32) -> f32 {
    (a - b + 540.0).rem_euclid(360.0) - 180.0
}

fn angle_diff(a: f32, b: f32) -> f32 {
    turned(a, b).abs()
}

/// Degrees of ring place `s` (y points down).
pub fn place_angle(s: u8) -> f32 {
    90.0 + 45.0 * s as f32
}

/// The place the stick points at.
pub fn place_of((x, y): (f32, f32)) -> u8 {
    ((y.atan2(x).to_degrees() - 90.0) / 45.0).round().rem_euclid(8.0) as u8 % PLACES
}

#[derive(Clone, Copy, PartialEq)]
enum Did {
    Nothing,
    Push,
    Turn,
    Jump,
    Leave,
}

/// One stick as a ring of 8 places.
struct Stick {
    on: bool,
    /// The place that sounds, and the one the thumb is on since `since`: it sounds once the thumb is slow, or after `settle` ms.
    place: u8,
    aim: u8,
    since: f64,
    settle: f64,
    vel: u8,
    /// It has been at the centre since the notes were last cut.
    armed: bool,
    /// The last looks: when, how far, at what angle.
    past: Vec<(f64, f32, f32)>,
    attack: f64,
    off: f64,
    off_angle: f32,
}

impl Stick {
    fn new(settle: f64) -> Self {
        Stick { on: false, place: 0, aim: 0, since: f64::MIN, settle, vel: VEL_BUTTON, armed: false, past: Vec::new(), attack: f64::MIN, off: f64::MIN, off_angle: 0.0 }
    }

    fn reset(&mut self) {
        (self.on, self.armed) = (false, false);
        self.past.clear();
    }

    /// What the thumb just did. When `sharp`, a turn is a push too, and every push is as hard.
    fn read(&mut self, at: (f32, f32), t: f64, sharp: bool) -> Did {
        let (r, angle) = (at.0.hypot(at.1), at.1.atan2(at.0).to_degrees());
        self.past.retain(|p| p.0 >= t - SLOW_MS - FAST_MS);
        self.past.push((t, r, angle));
        if r < OFF {
            self.armed = true;
        }
        if self.on {
            if r < OFF {
                (self.on, self.off, self.off_angle) = (false, t, place_angle(self.aim));
                return Did::Leave;
            }
            // Under the push level a thumb letting go does not turn.
            if r < ON {
                self.since = t;
                return Did::Nothing;
            }
            if angle_diff(angle, place_angle(self.aim)) > 22.5 + STICKY {
                if sharp {
                    // The stick sprang back so fast that no look saw it at the centre: the same guard as after a release.
                    if r < SPRING_PUSH && angle_diff(angle, place_angle(self.aim)) > OPPOSITE_DEG {
                        (self.on, self.off, self.off_angle) = (false, t, place_angle(self.aim));
                        return Did::Leave;
                    }
                    if t - self.attack < SHARP_GAP_MS {
                        return Did::Nothing;
                    }
                }
                (self.aim, self.since) = (place_of(at), t);
            }
            let repair = t - self.attack <= REPAIR_MS;
            if self.aim == self.place || !repair && t - self.since < self.settle && self.moving(r, angle, t) {
                return Did::Nothing;
            }
            self.place = self.aim;
            if sharp {
                self.vel = VEL_SHARP;
                if self.settle == 0.0 {
                    self.attack = t; // for the gap; with a settle time only a push from the centre has its aim repaired
                }
                return Did::Push;
            }
            return if repair { Did::Jump } else { Did::Turn };
        }
        if !self.armed || r < ON || (t - self.off < SPRING_MS && angle_diff(angle, self.off_angle) > OPPOSITE_DEG && r < SPRING_PUSH) {
            return Did::Nothing;
        }
        // The fastest recent speed, so that a stick resting off centre does not make the next push soft.
        let speed = self.past.iter().filter(|p| t - p.0 >= FAST_MS).map(|p| (r - p.1.max(TOUCH)) as f64 / (t - p.0)).fold(0.0, f64::max);
        let ms = ((ON - TOUCH) as f64 / speed).clamp(FAST_MS, SLOW_MS); // still: infinite, so the slowest
        let soft = (ms / FAST_MS).ln() / (SLOW_MS / FAST_MS).ln();
        self.vel = if sharp { VEL_SHARP } else { (127.0 - soft * (127 - VEL_MIN) as f64).round() as u8 };
        self.place = if self.settle > 0.0 { self.heading(at, angle, t) } else { place_of(at) };
        (self.on, self.aim, self.attack) = (true, self.place, t);
        Did::Push
    }

    /// The thumb is on its way, not slowing down on a place.
    fn moving(&self, r: f32, angle: f32, t: f64) -> bool {
        self.past.iter().rev().find(|p| t - p.0 >= TURNING_MS).is_none_or(|p| {
            let far = (r * r + p.1 * p.1 - 2.0 * r * p.1 * (angle - p.2).to_radians().cos()).max(0.0).sqrt();
            far > STEADY * (t - p.0) as f32
        })
    }

    /// The place of a push. Just past an edge the thumb is turning back over, it is the one it goes to: no second chord a moment later.
    fn heading(&self, at: (f32, f32), angle: f32, t: f64) -> u8 {
        let place = place_of(at);
        let Some(from) = self.past.iter().find(|p| p.1 >= TOUCH && t - p.0 <= TURNING_MS) else { return place };
        let by = turned(angle, from.2);
        let next = (place + if by > 0.0 { 1 } else { PLACES - 1 }) % PLACES;
        let edge = angle_diff(angle, place_angle(next)) - 22.5;
        if edge <= STICKY && by.abs() as f64 * REPAIR_MS >= edge as f64 * (t - from.0).max(1.0) { next } else { place }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Part {
    Chord,
    Lead,
    Arp,
    Bass,
    /// The melody again, played by B.
    Answer,
    /// The melody note the mouse pinned.
    Pin,
    /// A string plucked with the mouse: it dies away, the other parts hold their notes.
    String,
}

/// What the synth is told: one track sound plays every part, so a key two parts want is one note. It ends when the last lets go.
#[derive(Default)]
pub(super) struct Mix {
    /// Who holds which key, and the velocity it plays with.
    pub(super) on: Vec<(Part, u8, u8)>,
    pub(super) out: Vec<NoteEvent>,
    /// Nothing slides, what moves is struck.
    sharp: bool,
    /// Notes glide slowly, and come in gently from silence. Never on with `sharp`.
    soft: bool,
    /// X is on: the chord is held without sounding (velocity 0), its notes run one at a time.
    hushed: bool,
    /// The strongest attack of this step (0..127, of the sticks' own notes) and whether a place was passed: the pad buzzes.
    attack: u8,
    tick: bool,
}

/// The touch as the synth hears it: the melody over the chord, and a slow push not much under a flick.
pub(super) fn level(part: Part, touch: u8) -> u8 {
    let t = (touch.clamp(VEL_MIN, 127) - VEL_MIN) as f32 / (127 - VEL_MIN) as f32;
    let (from, to) = match part {
        Part::Lead | Part::Pin | Part::Answer => (92.0, 127.0),
        Part::Chord => (54.0, 72.0),
        Part::Arp => (78.0, 87.0), // never `FRONT_VELOCITY`: it lies under the melody
        Part::Bass => (70.0, 100.0),
        Part::String => (50.0, 81.0), // under the melody: a recorded sound goes by the square of it, the synth much less
    };
    (from + (to - from) * t) as u8
}

impl Mix {
    /// How loud `key` sounds now (0: it does not).
    pub(super) fn loudest(&self, key: u8) -> u8 {
        self.on.iter().filter(|o| o.1 == key).map(|o| o.2).max().unwrap_or(0)
    }

    /// Whether the notes of `part` start and move gently.
    fn gentle(&self, part: Part) -> bool {
        self.soft && part != Part::Arp
    }

    pub(super) fn on(&mut self, part: Part, key: u8, touch: u8) {
        if !matches!(part, Part::Arp | Part::Bass | Part::Answer) && !self.gentle(part) {
            self.attack = self.attack.max(touch);
        }
        self.join(part, key, if part == Part::Chord && self.hushed { 0 } else { level(part, touch) });
    }

    /// Under a louder part that holds this key the note would not be heard: that one is not struck again.
    pub(super) fn join(&mut self, part: Part, key: u8, velocity: u8) {
        self.give_way(part, key);
        let now = self.loudest(key);
        let velocity = if part == Part::Answer && now > 0 { 0 } else { velocity };
        if velocity > 0 && velocity >= now {
            if now > 0 {
                self.end(key);
            }
            self.out.push(NoteEvent::NoteOn { key, velocity });
        }
        self.on.push((part, key, velocity));
    }

    /// An answer leaves its key to any other part that wants it: it is held without sounding, there and where it slides to.
    fn give_way(&mut self, part: Part, key: u8) {
        if part != Part::Answer && self.on.iter().any(|o| (o.0, o.1) == (Part::Answer, key)) {
            self.off(Part::Answer, key);
            self.on.push((Part::Answer, key, 0));
        }
    }

    /// Where `key` began in this very step, by an attack or a slide: nothing of it has sounded yet.
    fn begun(&mut self, key: u8) -> Option<usize> {
        self.out.iter().rposition(|e| matches!(e, NoteEvent::NoteOn { key: k, .. } | NoteEvent::Slide { to: k, .. } if *k == key))
    }

    /// Ends `key`; what only began in this step is taken back.
    fn end(&mut self, key: u8) {
        match self.begun(key).map(|i| self.out.remove(i)) {
            Some(NoteEvent::NoteOn { .. }) => {}
            Some(NoteEvent::Slide { from, .. }) => self.out.push(NoteEvent::NoteOff { key: from }),
            _ => self.out.push(NoteEvent::NoteOff { key }),
        }
    }

    /// The events of a step, in the order a take plays them again: what ends, what moves, what starts (low keys first).
    pub(super) fn events(&mut self) -> Vec<NoteEvent> {
        let gentle = |key, velocity| self.on.iter().filter(|o| (o.1, o.2) == (key, velocity)).all(|o| self.gentle(o.0));
        let eased: Vec<_> = self.out.iter().filter_map(|e| match *e { NoteEvent::NoteOn { key, velocity } if self.soft && gentle(key, velocity) => Some(NoteEvent::Ease { key, ms: SOFT_IN_MS }), _ => None }).collect();
        self.out.extend(eased);
        self.out.sort_by_key(|e| match e {
            NoteEvent::NoteOff { .. } => 0,
            NoteEvent::NoteOn { key, .. } => 2 + *key as u16,
            _ => 1,
        });
        std::mem::take(&mut self.out)
    }

    pub(super) fn off(&mut self, part: Part, key: u8) {
        let sounded = self.loudest(key) > 0;
        self.on.retain(|o| (o.0, o.1) != (part, key));
        if sounded && self.loudest(key) == 0 {
            self.end(key);
        }
    }

    /// The chord stops sounding, or sounds again (struck with `touch`), while whoever holds it goes on holding it.
    fn hush(&mut self, on: bool, touch: u8) {
        self.hushed = on;
        for key in self.on.iter().filter(|o| o.0 == Part::Chord).map(|o| o.1).collect::<Vec<_>>() {
            self.off(Part::Chord, key);
            self.on(Part::Chord, key, touch);
        }
    }

    fn slide_ms(&self, part: Part) -> u8 {
        if self.soft { SOFT_SLIDE_MS } else if part == Part::Lead { SLIDE_MS } else { CHORD_SLIDE_MS }
    }

    /// `from` goes on at `to`. When another part holds one of the two keys the note cannot move: it ends and starts again.
    pub(super) fn slide(&mut self, part: Part, from: u8, to: u8, ms: u8) {
        let Some(i) = self.on.iter().position(|o| (o.0, o.1) == (part, from)) else { return };
        let vel = self.on.remove(i).2;
        if vel == 0 {
            return self.on.push((part, to, 0));
        }
        self.give_way(part, to);
        if self.sharp {
            if self.loudest(from) == 0 {
                self.end(from);
            }
            return self.on(part, to, VEL_SHARP);
        }
        if self.loudest(from) == 0 && self.loudest(to) == 0 {
            match self.begun(from).map(|i| &mut self.out[i]) {
                Some(NoteEvent::NoteOn { key, .. }) => *key = to,
                None => self.out.push(NoteEvent::Slide { from, to, ms }),
                // Two moves in one step (4 ms): a new attack rather than slides that cross.
                Some(_) => {
                    self.end(from);
                    self.out.push(NoteEvent::NoteOn { key: to, velocity: vel });
                }
            }
            return self.on.push((part, to, vel));
        }
        if self.loudest(from) == 0 {
            self.end(from);
        }
        self.join(part, to, vel);
    }
}

/// Who holds a key of a part: the stick or the lock.
pub(super) const STICK: usize = 0;
const HELD: usize = 1;

/// The notes of the chord or of the melody. A key sounds while one of the two holds it.
pub(super) struct Hand {
    part: Part,
    own: [Vec<u8>; 2],
    /// Its stick was clicked: what the fingers let go of goes on.
    locked: bool,
    /// When the fingers let go, for the lock to catch.
    last: f64,
}

impl Hand {
    pub(super) fn new(part: Part) -> Self {
        Hand { part, own: Default::default(), locked: false, last: f64::MIN }
    }

    fn sounding(&self, key: u8) -> bool {
        self.own.iter().any(|o| o.contains(&key))
    }

    fn silent(&self) -> bool {
        self.own.iter().all(Vec::is_empty)
    }

    pub(super) fn keys(&self) -> Vec<u8> {
        let mut k = self.own.concat();
        k.sort_unstable();
        k.dedup();
        k
    }

    pub(super) fn take(&mut self, m: &mut Mix, by: usize, key: u8, touch: u8, attack: bool) {
        let on = self.sounding(key);
        if on && attack {
            m.off(self.part, key);
        }
        if !on || attack {
            m.on(self.part, key, touch);
        }
        if !self.own[by].contains(&key) {
            self.own[by].push(key);
        }
    }

    fn drop(&mut self, m: &mut Mix, by: usize, key: u8) {
        self.own[by].retain(|k| *k != key);
        if self.sounding(key) {
            return;
        }
        if by == HELD || !self.locked { m.off(self.part, key) } else { self.own[HELD].push(key) }
    }

    /// Moves what sounds to `want` with no new attack: common keys stay, the others slide in pitch order.
    pub(super) fn retarget(&mut self, m: &mut Mix, want: &[u8], ms: u8, touch: u8) {
        for by in [STICK, HELD] {
            if self.own[by].is_empty() {
                continue;
            }
            let sorted = |mut k: Vec<u8>| {
                k.sort_unstable();
                k
            };
            let gone = sorted(self.own[by].iter().copied().filter(|k| !want.contains(k)).collect());
            let come = sorted(want.iter().copied().filter(|k| !self.own[by].contains(k)).collect());
            for (&from, &to) in gone.iter().zip(&come) {
                self.own[by].retain(|k| *k != from);
                if !self.sounding(from) && !self.sounding(to) {
                    m.slide(self.part, from, to, ms);
                    self.own[by].push(to);
                } else {
                    self.own[by].push(from);
                    self.drop(m, by, from);
                    self.take(m, by, to, touch, false);
                }
            }
            gone.iter().skip(come.len()).for_each(|&k| self.drop(m, by, k));
            come.iter().skip(gone.len()).for_each(|&k| self.take(m, by, k, touch, false));
        }
    }

    fn release(&mut self, m: &mut Mix, by: usize, t: f64) {
        let gone = self.own[by].clone();
        gone.iter().for_each(|&k| self.drop(m, by, k));
        if !gone.is_empty() && by != HELD && self.silent() {
            self.last = t;
        }
    }

    /// Its stick is clicked. Just after the fingers let go, `keys` (what they played, in the key and octave of now) go on.
    fn click(&mut self, m: &mut Mix, keys: &[u8], t: f64) {
        self.locked = !self.locked;
        if !self.locked {
            self.release(m, HELD, t);
        } else if self.silent() && t - self.last <= CATCH_MS {
            let touch = if m.gentle(self.part) { VEL_BUTTON } else { VEL_MIN };
            keys.iter().for_each(|&k| self.take(m, HELD, k, touch, true));
        }
    }

    /// The stick takes over all that sounds: a soft push glides from there.
    fn grab(&mut self) {
        self.own = [self.keys(), Vec::new()];
    }

    pub(super) fn clear(&mut self, m: &mut Mix) {
        self.keys().into_iter().for_each(|k| m.off(self.part, k));
        self.own.iter_mut().for_each(Vec::clear);
        self.last = f64::MIN;
    }
}

/// A change of the melody, for B: when, and the ring place it went to, how hard, and whether it slid there (`None`: let go).
type Said = (f64, Option<(u8, u8, bool)>);

pub struct Player {
    /// The chosen key (0 = C), scale (`STEPS`) and octave (-`OCTAVES`..=`OCTAVES`): see `set`.
    key: u8,
    scale: u8,
    octave: i32,
    left: Stick,
    right: Stick,
    chord: Hand,
    lead: Hand,
    arp: Option<u8>,
    bass: Option<u8>,
    m: Mix,
    /// A is on and a chord is held.
    walk: Option<Walk>,
    /// How loud each key of it is played, by the sound (see `walk_levels`).
    walk_levels: [f32; WALK_KEYS.1],
    walk_late: [f32; LATE_TENTHS],
    /// What the right stick has played since the last silence; what B still has to play of its answer, its note, and the ring place of that one.
    phrase: Vec<Said>,
    answer: Vec<Said>,
    reply: Hand,
    replied: u8,
    /// LT and RT: -1..1, to the scale note below or above. What each bent key was last told (cents).
    push: f32,
    told: Vec<(u8, i16)>,
    /// Each key that sounds, the part that struck it, and the level it was last told: it stays on that side when another part goes on with it.
    levels: Vec<(u8, Part, f32)>,
    /// Y: since when everything dives.
    drop: Option<f64>,
    voicing: Option<[i32; 3]>,
    /// The place of the chord the melody that sounds was fitted to. The chord may change since: a note that sounds never moves with it.
    fit: u8,
    /// While the cascade or the bass line runs, in a silence too: since when it is in column `arp_col`. Then the column its note started in, how it runs,
    /// and when X was last pressed.
    arp_from: Option<f64>,
    arp_col: usize,
    arp_head: usize,
    /// The note of `arp_head` has sounded its `length`: silence until the next column.
    arp_done: bool,
    /// When its note was last struck.
    arp_struck: f64,
    style: ArpStyle,
    tempo: f32,
    pressed: f64,
    /// The buttons of the last step, as the fingers have them and as they count (`None`: the first one, nothing counts as pressed).
    fingers: Option<u16>,
    was: Option<u16>,
    /// When each direction of `CROSS` steps again if it is still held.
    repeat: [f64; 4],
    /// Since when X is pressed; A, B and X left on; X when its press only turned it off.
    since: Option<f64>,
    latched: u16,
    spent: u16,
}

/// Where the bass line of A is. It is two drawings long, on the `strong` places: root, fifth, octave, fifth, over and over, and the scale note next
/// to the root on the last one, on the way back to it.
#[derive(Clone, Copy)]
struct Walk {
    /// When this note began.
    at: f64,
    /// Notes since the root.
    n: usize,
    /// It is on the last one.
    back: bool,
    /// The second time through the drawing.
    second: bool,
}

impl Walk {
    /// The column `c` starts, each lasts `col` ms: whether a note comes with it.
    fn step(&mut self, grid: &Grid, c: usize, t: f64, col: f64) -> bool {
        // With too few notes to follow: on the beats, and the way back in the last column.
        let (place, last) = match grid.strong() {
            Some(p) => (p[c], !p[c + 1..].contains(&true)),
            None => (c.is_multiple_of(4) || self.second && self.n > 1 && c == COLS - 1, c == COLS - 1),
        };
        // The way back waits for its root, whatever the drawing has become. A chord struck just before a place stands for the note there.
        let waits = if self.back { c != 0 } else { t - self.at < (WALK_GAP as f64 - 0.5) * col };
        if !place || waits {
            return false;
        }
        self.second ^= c == 0;
        self.n = if c == 0 && !self.second { 0 } else { self.n + 1 };
        (self.back, self.at) = (self.second && last && self.n > 2, t);
        true
    }
}

impl Default for Player {
    fn default() -> Self {
        Player { walk_levels: [1.0; WALK_KEYS.1], walk_late: [1.0; LATE_TENTHS], key: 0, scale: 1, octave: 0, left: Stick::new(SETTLE_MS), right: Stick::new(0.0), chord: Hand::new(Part::Chord), lead: Hand::new(Part::Lead), arp: None, bass: None, m: Mix::default(), walk: None, phrase: Vec::new(), answer: Vec::new(), reply: Hand::new(Part::Answer), replied: 0, push: 0.0, told: Vec::new(), levels: Vec::new(), drop: None, voicing: None, fit: 0, arp_from: None, arp_col: 0, arp_head: 0, arp_done: false, arp_struck: f64::MIN, style: ArpStyle::default(), tempo: TEMPO, pressed: f64::MIN, fingers: None, was: None, repeat: [f64::MAX; 4], since: None, latched: 0, spent: 0 }
    }
}

impl Player {
    pub fn tuning(&self) -> (u8, u8, i32) {
        (self.scale, self.key, self.octave)
    }

    /// Scale, key and octave chosen on screen. What sounds follows at once.
    pub fn set(&mut self, scale: u8, key: u8, octave: i32) -> Vec<NoteEvent> {
        let new = (scale.min(STEPS.len() as u8 - 1), key.min(11), octave.clamp(-OCTAVES, OCTAVES));
        if new != self.tuning() {
            (self.scale, self.key, self.octave) = new;
            self.follow();
        }
        self.events()
    }

    pub fn arp_style(&self) -> ArpStyle {
        self.style
    }

    /// How the cascade runs, and the tempo of the song. A run goes on from the column it is in.
    pub fn set_arp_style(&mut self, s: ArpStyle, tempo: f32) {
        (self.style, self.tempo) = (s.checked(), tempo);
    }

    /// The `walk_levels` of the sound the pad plays.
    pub fn set_walk_levels(&mut self, levels: WalkLevels) {
        (self.walk_levels, self.walk_late) = levels;
    }

    fn base(&self) -> i32 {
        root(self.key) + 12 * self.octave
    }

    /// The inversion that moves the least from the last chord. The octave never pushes it down into the mud.
    fn chord_keys(&mut self) -> [i32; 3] {
        if let Some(v) = self.voicing {
            return v;
        }
        self.voice(None)
    }

    fn voice(&mut self, from: Option<[i32; 3]>) -> [i32; 3] {
        let pcs = chord_steps(self.scale, self.left.place).map(|s| (root(self.key) + s) % 12);
        let mid = (self.base() - 2).clamp(54, 70);
        let best = voicing(pcs, mid, from);
        self.voicing = Some(best);
        best
    }

    fn melody_key(&self, step: i32) -> u8 {
        let k = self.base() + 12 + step;
        // The top of the highest octave: MIDI stops at 127.
        (if k > 127 { k - 12 } else { k }) as u8
    }

    fn melody(&self) -> i32 {
        melody_step(self.scale, self.fit, self.right.place)
    }

    fn follow_lead(&mut self, ms: u8) {
        let want = self.melody_key(self.melody());
        self.lead.retarget(&mut self.m, &[want], ms, self.right.vel);
    }

    /// How far (cents) LT and RT take the melody: at full press to the scale note next to it.
    fn bend(&self) -> (u8, i16) {
        let step = self.melody();
        let to = neighbour(self.scale, self.fit, step, if self.push < 0.0 { -1 } else { 1 });
        (self.melody_key(step), ((to - step) as f32 * 100.0 * self.push.abs()).round() as i16)
    }

    /// How much of its level a note of `part` sounds at.
    fn share(&self, part: Part, key: u8) -> f32 {
        // The line of A has a level of its own for each sound, and the Balance turns it down with the chord. (A key it has left may go on as a note of the chord.)
        if part == Part::Bass && self.bass == Some(key) {
            let own = if self.walk.is_some() { self.walk_levels[(key - WALK_KEYS.0) as usize] } else { 1.0 };
            // Its notes last a beat.
            let late = if self.walk.is_some() { self.walk_late[((600.0 / self.tempo) as usize).clamp(1, LATE_TENTHS) - 1] } else { 1.0 };
            return (own * self.style.level(false) * (self.style.bass as f32 / 100.0)).min(LINE_TOP) * late;
        }
        self.style.level(matches!(part, Part::Lead | Part::Answer)) * if part == Part::Answer { ANSWER_LEVEL } else { 1.0 }
    }

    /// The events of a step, and what they and the triggers make of the bends.
    fn events(&mut self) -> Vec<NoteEvent> {
        let mut out = self.m.events();
        for e in &out {
            match e {
                NoteEvent::NoteOn { key, .. } | NoteEvent::NoteOff { key } => {
                    self.told.retain(|b| b.0 != *key);
                    self.levels.retain(|l| l.0 != *key);
                }
                NoteEvent::Slide { from, to, .. } => {
                    self.told.iter_mut().filter(|b| b.0 == *from).for_each(|b| b.0 = *to);
                    self.levels.iter_mut().filter(|l| l.0 == *from).for_each(|l| l.0 = *to);
                }
                _ => {}
            }
            if let NoteEvent::NoteOn { key, velocity } = *e {
                let part = [Part::Lead, Part::Answer, Part::Bass].into_iter().find(|p| self.m.on.contains(&(*p, key, velocity)));
                self.levels.push((key, part.unwrap_or(Part::Chord), 1.0));
            }
        }
        // Told just before the notes that start, the order a take keeps; a held note follows the knob.
        let at = out.iter().position(|e| matches!(e, NoteEvent::NoteOn { .. })).unwrap_or(out.len());
        let mut marks: Vec<_> = out[at..].iter().filter_map(|e| if let NoteEvent::NoteOn { key, velocity } = e { Some(self.marks(*key, *velocity)) } else { None }).flatten().collect();
        for i in 0..self.levels.len() {
            let (key, part, now) = self.levels[i];
            let by = self.share(part, key);
            if by != now {
                self.levels[i].2 = by;
                marks.push(NoteEvent::Level { key, by });
            }
        }
        out.splice(at..at, marks);
        let mut want = if self.push == 0.0 { Vec::new() } else { vec![self.bend()] };
        want.retain(|b| self.lead.sounding(b.0));
        // A key the melody has left (another part goes on with it) or that no trigger bends any more goes back.
        want.extend(self.told.iter().filter(|b| b.1 != 0 && want.iter().all(|w| w.0 != b.0)).map(|b| (b.0, 0)).collect::<Vec<_>>());
        for (key, cents) in want {
            if self.told.iter().find(|b| b.0 == key).map_or(0, |b| b.1) != cents {
                self.told.retain(|b| b.0 != key);
                self.told.push((key, cents));
                out.push(NoteEvent::Bend { key, cents });
            }
        }
        out
    }

    /// The chord that sounds goes to its new place, key, scale or octave.
    fn follow_chord(&mut self, ms: u8) {
        let want = self.voice(self.voicing).map(|k| k as u8);
        self.chord.retarget(&mut self.m, &want, ms, self.left.vel);
    }

    /// Everything that sounds goes to the new key, scale or octave.
    fn follow(&mut self) {
        self.follow_chord(self.m.slide_ms(Part::Chord));
        self.follow_lead(self.m.slide_ms(Part::Lead));
        let (reply, ms) = (self.answer_key(self.replied), self.m.slide_ms(Part::Lead));
        self.reply.retarget(&mut self.m, &[reply], ms, VEL_BUTTON);
    }

    /// Whether a column starts now.
    fn tick(&mut self, t: f64) -> bool {
        match self.arp_from.map(|from| from + self.arp_ms()) {
            None => (self.arp_col, self.arp_from) = (0, Some(t)),
            Some(end) if t >= end => {
                self.arp_col = (self.arp_col + 1) % COLS;
                self.arp_from = Some(if end + self.arp_ms() < t { t } else { end }); // else the clock jumped, or it runs faster now
            }
            _ => return false,
        }
        true
    }

    /// How long the column the cascade is in lasts.
    fn arp_ms(&self) -> f64 {
        self.between(self.arp_col, self.arp_col + 1)
    }

    /// From the start of a column to the start of another (ms).
    fn between(&self, from: usize, to: usize) -> f64 {
        let grid = self.style.grid();
        (grid.start(to) - grid.start(from)) * ARP_MS * (TEMPO / self.tempo) as f64
    }

    /// The note that began in column `head` has sounded its share (`length`) of its drawing.
    fn arp_over(&self, head: usize, t: f64) -> bool {
        let since = self.between(head, self.arp_col) + t - self.arp_from.unwrap_or(t);
        self.style.length < 100 && since >= self.between(head, self.style.grid().end(head)) * self.style.length as f64 / 100.0
    }

    /// The next run starts from its first column.
    fn arp_stop(&mut self) {
        self.arp_to(None);
        self.arp_from = None;
    }

    fn arp_to(&mut self, key: Option<u8>) {
        if let Some(k) = self.arp {
            self.m.off(Part::Arp, k);
        }
        if let Some(k) = key {
            self.m.on(Part::Arp, k, VEL_ARP);
        }
        self.arp = key;
    }

    /// How high the cascade is now (see `Grid`).
    pub fn cascade(&self) -> Option<u8> {
        self.arp.and_then(|_| self.style.grid().note(self.arp_col)).map(|n| n.1)
    }

    /// The column the cascade is in.
    pub fn column(&self) -> Option<u8> {
        self.arp_from.filter(|_| self.m.hushed).map(|_| self.arp_col as u8)
    }

    /// The bass of the chord: its root, low, or the note A has walked to from there.
    fn bass_note(&self) -> u8 {
        let chord = chord_steps(self.scale, self.left.place);
        let up = match self.walk {
            Some(w) if w.back => neighbour(self.scale, self.left.place, chord[0], 1) - chord[0],
            Some(w) => [0, chord[2] - chord[0], 12, chord[2] - chord[0]][w.n % 4],
            None => 0,
        };
        bass_key(root(self.key) + chord[0]) + up as u8
    }

    /// The key of ring place `i` in an answer, over the chord of now.
    fn answer_key(&self, i: u8) -> u8 {
        let key = |i| self.melody_key(melody_step(self.scale, self.left.place, i));
        if key(PLACES - 1) + 12 > ANSWER_TOP { key(i) - 12 } else { key(i) + 12 }
    }

    /// What the melody did at `t` joins its phrase: `said`, the ring place it went to, or a note that ended (or that a lock caught again).
    fn remember(&mut self, said: Option<(u8, u8, bool)>, t: f64) {
        let phrase = &mut self.phrase;
        match (said, phrase.last()) {
            (Some(_), _) => phrase.push((t, said)),
            (None, Some((_, Some(_)))) if self.lead.silent() => phrase.push((t, None)),
            (None, Some((_, None))) if !self.lead.silent() => _ = phrase.pop(),
            _ => return,
        }
        let notes = |p: &[Said]| p.iter().filter(|s| s.1.is_some()).count();
        while notes(phrase) > ANSWER_NOTES || notes(phrase) > 1 && t - phrase[0].0 > ANSWER_MAX_MS || phrase.first().is_some_and(|s| s.1.is_none()) {
            phrase.remove(0);
        }
    }

    /// B: a phrase that has ended is played again, once (`on`), and what is due of it now sounds.
    fn play_answer(&mut self, on: bool, t: f64) {
        if !on {
            self.answer.clear();
            self.reply.clear(&mut self.m);
        }
        if let Some(&(end, None)) = self.phrase.last() {
            let breath = self.phrase.windows(2).filter(|w| w[0].1.is_none()).map(|w| w[1].0 - w[0].0).fold(0.0, f64::max);
            if t - end >= (breath * BREATH).clamp(ANSWER_MS.0, ANSWER_MS.1) {
                let phrase = std::mem::take(&mut self.phrase);
                if on {
                    let from = phrase[0].0.max(end - ANSWER_MAX_MS);
                    self.answer = phrase.into_iter().map(|(at, said)| (t + (at - from).max(0.0), said)).collect();
                }
            }
        }
        while self.answer.first().is_some_and(|a| t >= a.0) {
            let Some((place, vel, slid)) = self.answer.remove(0).1 else {
                self.reply.clear(&mut self.m);
                continue;
            };
            self.replied = place;
            let key = self.answer_key(place);
            if slid {
                let ms = self.m.slide_ms(Part::Lead);
                self.reply.retarget(&mut self.m, &[key], ms, vel);
            }
            if !slid || self.reply.silent() {
                self.reply.clear(&mut self.m);
                self.reply.take(&mut self.m, STICK, key, vel, true);
            }
        }
    }

    /// One bass note under everything.
    fn bass_to(&mut self, want: Option<u8>, strike: bool, touch: u8) {
        if want == self.bass && !strike {
            return;
        }
        match (self.bass, want) {
            (Some(from), Some(to)) if !strike => self.m.slide(Part::Bass, from, to, self.m.slide_ms(Part::Bass)),
            (from, to) => {
                from.into_iter().for_each(|k| self.m.off(Part::Bass, k));
                to.into_iter().for_each(|k| self.m.on(Part::Bass, k, touch));
            }
        }
        self.bass = want;
    }

    /// The buttons that count: those down, and the switches. A press on A or B turns it on or off, however long; X stays on after a short one.
    fn switches(&mut self, fingers: u16, t: f64) -> u16 {
        let mut hit = fingers & !self.fingers.replace(fingers).unwrap_or(fingers);
        if hit & X != 0 && t - std::mem::replace(&mut self.pressed, t) <= DOUBLE_MS {
            // On, whatever the first press did.
            self.style.pick((self.style.preset as usize + 1) % self.style.names().count());
            self.latched |= X;
            hit &= !X;
        }
        self.latched ^= hit & (A | B);
        if hit & X & self.latched != 0 {
            self.latched ^= X;
            self.spent = X;
        } else if hit & X != 0 {
            self.since = Some(t);
        } else if fingers & X == 0 && self.since.take().is_some_and(|s| t - s < SHORT_MS) {
            self.latched |= X;
        }
        self.spent &= fingers;
        fingers & !(self.spent | A | B) | self.latched
    }

    /// The pad as it is at `t` (ms, any origin): the notes and controls that change.
    pub fn step(&mut self, pad: &Pad, t: f64) -> Vec<NoteEvent> {
        (self.m.attack, self.m.tick) = (0, false);
        // Y let go: everything that was on is off, and a button still down counts from its next press.
        if self.drop.is_some_and(|from| pad.buttons & Y == 0 && t - from >= DROP_MS) {
            self.silence();
            (self.fingers, self.spent) = (Some(pad.buttons), pad.buttons & X);
        }
        let preset = self.style.preset;
        let buttons = self.switches(pad.buttons, t);
        let was = self.was.replace(buttons).unwrap_or(buttons);
        let down = |b: u16| buttons & b != 0;
        let hit = |b: u16| down(b) && was & b == 0;
        let (mut strike, mut vel) = (false, VEL_BUTTON);
        self.chord_keys(); // the first chord moves the least from the one of the lowest place
        if hit(LB) {
            (self.m.sharp, self.m.soft) = (!self.m.sharp, false);
        }
        if hit(RB) {
            (self.m.sharp, self.m.soft) = (false, !self.m.soft);
        }
        self.push = pressure(pad.rt) - pressure(pad.lt);

        let mut to = self.tuning();
        let mut steps = [false; 4];
        for ((b, next), step) in CROSS.into_iter().zip(&mut self.repeat).zip(&mut steps) {
            *step = hit(b) || down(b) && t >= *next;
            if *step {
                *next = t + if hit(b) { REPEAT_MS.0 } else { REPEAT_MS.1 };
            }
        }
        let [up, below, left, right] = steps;
        to.1 = (to.1 + if right { 1 } else if left { 11 } else { 0 }) % 12;
        to.2 = (to.2 + up as i32 - below as i32).clamp(-OCTAVES, OCTAVES);
        let moved = to != self.tuning();
        (_, self.key, self.octave) = to;
        if moved {
            self.follow();
        }

        // X: the chord runs, one note at a time (below). Before the sticks: a chord struck now is not heard as a block.
        if hit(X) || self.style.preset != preset {
            self.arp_stop();
            self.m.hush(true, 0);
        } else if !down(X) && self.m.hushed {
            self.arp_to(None); // the bass line goes on
            self.m.hush(false, self.left.vel);
        }

        // Y: the drop, until it is let go (above).
        if self.drop.is_none() && hit(Y) {
            self.drop = Some(t);
            self.m.out.push(NoteEvent::Drop(true));
        }

        if hit(R3) {
            let key = self.melody_key(self.melody());
            self.lead.click(&mut self.m, &[key], t);
        }
        if hit(L3) {
            let keys = self.chord_keys().map(|k| k as u8);
            self.chord.click(&mut self.m, &keys, t);
        }

        let chord = self.left.read(pad.left, t, self.m.sharp);
        match chord {
            Did::Nothing => {}
            Did::Push if self.m.soft && !self.chord.silent() => {
                (self.left.vel, self.left.attack) = (VEL_BUTTON, f64::MIN); // nothing struck, no aim to repair
                self.chord.grab();
                self.follow_chord(SOFT_SLIDE_MS);
            }
            Did::Push => {
                strike = !self.m.soft;
                if self.m.soft {
                    self.left.vel = VEL_BUTTON; // a slow push is not a weak one
                }
                vel = self.left.vel;
                self.chord.clear(&mut self.m); // one chord at a time, even locked
                self.follow_chord(0);
                for k in self.chord_keys() {
                    self.chord.take(&mut self.m, STICK, k as u8, vel, true);
                }
            }
            Did::Leave => self.chord.release(&mut self.m, STICK, t),
            turn => {
                self.follow_chord(if turn == Did::Jump { 0 } else { self.m.slide_ms(Part::Chord) });
                self.m.tick = true;
            }
        }
        let melody = self.right.read(pad.right, t, self.m.sharp);
        // Only a new note, struck or slid to, fits the chord of now.
        if matches!(melody, Did::Push | Did::Turn | Did::Jump) || self.lead.silent() {
            self.fit = self.left.place;
        }
        let mut said = None;
        match melody {
            Did::Nothing => {}
            Did::Push if self.m.gentle(Part::Lead) && !self.lead.silent() => {
                (self.right.vel, self.right.attack) = (VEL_BUTTON, f64::MIN);
                self.lead.grab();
                self.follow_lead(SOFT_SLIDE_MS);
                said = Some(true);
            }
            Did::Push => {
                if self.m.gentle(Part::Lead) {
                    self.right.vel = VEL_BUTTON;
                }
                self.lead.clear(&mut self.m); // one melody note at a time, even locked
                let key = self.melody_key(self.melody());
                self.lead.take(&mut self.m, STICK, key, self.right.vel, true);
                said = Some(false);
            }
            Did::Leave => self.lead.release(&mut self.m, STICK, t),
            turn => {
                self.follow_lead(if turn == Did::Jump { 0 } else { self.m.slide_ms(Part::Lead) });
                self.m.tick = true;
                said = Some(true);
            }
        }
        // A bad aim mended at once is not in the answer.
        let mended = if melody == Did::Jump { self.phrase.pop() } else { None };
        let (at, slid) = mended.and_then(|m| Some((m.0, m.1?.2))).unwrap_or((t, said == Some(true)));
        self.remember(said.map(|_| (self.right.place, self.right.vel, slid)), at);
        self.play_answer(down(B), t);

        // The cascade and the bass line run while a finger or the lock holds the chord, on the same columns: from the first one at a new chord,
        // unless the cascade is running.
        let (held, fresh) = (!self.chord.silent(), !matches!(chord, Did::Nothing | Did::Leave));
        let runs = held && (self.m.hushed || down(A));
        if !runs || fresh && !self.m.hushed {
            self.arp_from = None;
        }
        let again = runs && self.arp_from.is_none();
        let next = runs && self.tick(t);
        if !held {
            self.arp_to(None);
        } else if self.m.hushed {
            // The drawing may have changed since the last look: a note moved goes there, one gone ends, one new in this column starts.
            let note = self.style.grid().note(self.arp_col).map(|(head, h)| (head, (self.chord_keys()[h as usize % 3] + if h < 3 { 0 } else { 12 }) as u8));
            // Once over it stays so: a longer `length` does not strike it again in the middle.
            let fresh = next && note.is_some_and(|n| n.0 == self.arp_col);
            self.arp_done = !fresh && (self.arp_done || self.arp.is_some() && self.arp_over(self.arp_head, t));
            let note = note.filter(|(head, _)| !(self.arp_done && *head == self.arp_head));
            match (self.arp, note) {
                (Some(from), Some((head, k))) if head == self.arp_head && !(next && head == self.arp_col) => {
                    // The chord may have changed too: the note is struck at its place in the new one, the pace stays.
                    let left = self.between(self.arp_col, self.style.grid().end(head)) - (t - self.arp_from.unwrap_or(t));
                    if from != k && t - self.arp_struck >= ARP_GAP_MS && left >= ARP_GAP_MS {
                        self.arp_to(Some(k));
                        self.arp_struck = t;
                        if self.m.out.contains(&NoteEvent::NoteOff { key: from }) {
                            self.m.out.push(NoteEvent::Fade { key: from, ms: ARP_FADE_MS.into() });
                        }
                        if self.m.soft && self.m.out.contains(&NoteEvent::NoteOn { key: k, velocity: level(Part::Arp, VEL_ARP) }) {
                            self.m.out.push(NoteEvent::Ease { key: k, ms: ARP_FADE_MS });
                        }
                    }
                }
                (_, Some((head, k))) if head == self.arp_col => {
                    (self.arp_head, self.arp_struck) = (head, t);
                    self.arp_to(Some(k));
                }
                // A note made longer after its end is not struck again in the middle.
                _ => self.arp_to(None),
            }
        }

        // A: the root as soon as the chord changes, then the next notes on the strong places of the drawing, the cascade on or not.
        let was = self.walk.is_some();
        let mut walks = fresh || again;
        self.walk = (held && down(A)).then(|| match self.walk {
            Some(mut w) if !walks => {
                walks = next && w.step(&self.style.grid(), self.arp_col, t, ARP_MS * (TEMPO / self.tempo) as f64);
                w
            }
            _ => {
                walks = true;
                Walk { at: t, n: 0, back: false, second: false }
            }
        });
        // Turned on or off over a held chord, the bass is struck again: its level is told at the start of a note.
        let turned = held && self.bass.is_some() && was != self.walk.is_some();
        walks = turned || walks && self.walk.is_some();
        // A last note of one column is slid to: struck, a slow sound would not have the time to come in.
        let short = self.walk.is_some_and(|w| w.back) && self.arp_col == COLS - 1;
        if turned || walks && !self.m.soft && chord != Did::Jump && (self.m.sharp || !short) {
            (strike, vel) = (true, if self.m.sharp { VEL_SHARP } else { self.left.vel });
        }
        let old = self.bass.filter(|_| walks);
        self.bass_to(held.then(|| self.bass_note()), strike, vel.min(if self.walk.is_some() { VEL_WALK } else { VEL_BASS }));
        if let Some(key) = old.filter(|k| self.m.out.contains(&NoteEvent::NoteOff { key: *k })) {
            self.m.out.push(NoteEvent::Fade { key, ms: WALK_FADE_MS });
        }

        self.events()
    }

    /// Every note ends, and what was on is off. The sticks have to come back to the centre before they play again.
    fn silence(&mut self) {
        self.chord.clear(&mut self.m);
        self.lead.clear(&mut self.m);
        self.reply.clear(&mut self.m);
        self.arp_stop();
        (self.m.hushed, self.m.sharp, self.m.soft) = (false, false, false);
        self.bass_to(None, false, 0);
        self.left.reset();
        self.right.reset();
        (self.chord.locked, self.lead.locked, self.walk) = (false, false, None);
        (self.phrase, self.answer) = Default::default();
        (self.since, self.latched, self.pressed, self.repeat) = (None, 0, f64::MIN, [f64::MAX; 4]);
        // The brake lets go of silence: not even a tail of the old notes comes back.
        if self.drop.take().is_some() {
            self.m.out.extend([NoteEvent::Stop, NoteEvent::Drop(false)]);
        }
    }

    /// The pad is gone, or its notes must stop.
    pub fn release_all(&mut self) -> Vec<NoteEvent> {
        self.silence();
        // `spent` stays: a finger still on the button it turned off does not turn it on again.
        (self.push, self.fingers, self.was) = (0.0, None, None);
        self.events()
    }

    /// For a take that starts under it: every note that sounds, held by a thumb or a lock, with the marks and the bend it has. During the
    /// drop only that: everything has dived, and nothing comes back.
    pub fn held(&self) -> Vec<NoteEvent> {
        if self.drop.is_some() {
            return vec![NoteEvent::Drop(true)];
        }
        let mut on: Vec<(u8, u8)> = self.m.on.iter().map(|o| (o.1, self.m.loudest(o.1))).filter(|o| o.1 > 0).collect();
        on.sort_unstable();
        on.dedup();
        if on.is_empty() {
            return Vec::new();
        }
        let marks = on.iter().flat_map(|&(k, vel)| self.marks(k, vel));
        let levels = self.levels.iter().filter(|l| l.2 != 1.0).map(|&(key, _, by)| NoteEvent::Level { key, by });
        let bends = self.told.iter().filter(|b| b.1 != 0 && on.iter().any(|o| o.0 == b.0)).map(|&(key, cents)| NoteEvent::Bend { key, cents });
        [NoteEvent::Hold(true)].into_iter().chain(marks).chain(levels).chain(on.iter().map(|&(key, velocity)| NoteEvent::NoteOn { key, velocity })).chain(bends).collect()
    }

    /// What is said of `key` just before it starts with `velocity`: the bass of a chord stays under it unless it walks (A), and
    /// the melody leaves each step of the cascade more room.
    fn marks(&self, key: u8, velocity: u8) -> impl Iterator<Item = NoteEvent> + use<> {
        let bass = (self.bass == Some(key) && self.walk.is_none()).then_some(NoteEvent::Soft(key));
        let step = (self.arp == Some(key) && velocity <= level(Part::Arp, VEL_ARP)).then_some(NoteEvent::Near(key, 100));
        step.into_iter().chain(bass)
    }

    /// The places that sound: of the chord ring (the one the thumb is on, whose chord comes once it slows down), one bit each of the melody ring.
    pub fn lit(&self) -> (Option<u8>, u8) {
        let place = |i: u8| self.lead.sounding(self.melody_key(melody_step(self.scale, self.left.place, i))) || i == self.right.place && !self.lead.silent();
        ((!self.chord.silent()).then_some(if self.left.on { self.left.aim } else { self.left.place }), (0..PLACES).filter(|i| place(*i)).fold(0, |m, i| m | 1 << i))
    }

    /// The chord, the melody: only its lock holds it, no finger does.
    pub fn kept(&self) -> [bool; 2] {
        let only = |h: &Hand| !h.own[HELD].is_empty() && h.own[STICK].is_empty();
        [only(&self.chord) && !self.m.hushed, only(&self.lead)]
    }

    /// The parts that hold `key`.
    #[cfg(test)]
    pub(super) fn sounding(&self, key: u8) -> Vec<Part> {
        self.m.on.iter().filter(|o| o.1 == key && o.2 > 0).map(|o| o.0).collect()
    }

    /// Nothing sounds, or is about to: back from the drop, an answer.
    pub fn at_rest(&self) -> bool {
        self.m.on.is_empty() && self.drop.is_none() && self.phrase.is_empty() && self.answer.is_empty()
    }

    /// The chord, the melody: its stick is locked.
    pub fn locked(&self) -> [bool; 2] {
        [self.chord.locked, self.lead.locked]
    }

    pub fn soft(&self) -> bool {
        self.m.soft
    }

    /// Where LT and RT take the melody (-1..1).
    pub fn bent(&self) -> f32 {
        self.push
    }

    /// The buttons that count, for the picture: a switch left on is lit with no finger on it.
    pub fn buttons(&self) -> u16 {
        self.was.unwrap_or(0)
    }

    /// How hard the chord and the melody were last struck (0..1), for the picture.
    pub fn loudness(&self) -> (f32, f32) {
        (self.left.vel as f32 / 127.0, self.right.vel as f32 / 127.0)
    }

    /// While sharp is on: the place each thumb is on (`None`: it is not pushed).
    pub fn sharp(&self) -> Option<[Option<u8>; 2]> {
        self.m.sharp.then(|| [&self.left, &self.right].map(|s| s.on.then_some(s.aim)))
    }

    /// What the last step feels like: how strongly the pad buzzes and for how long (ms).
    pub fn buzz(&self) -> Option<(f32, u64)> {
        match (self.m.attack, self.m.tick) {
            (0, false) => None,
            (0, true) => Some((0.12, 15)),
            (a, _) => Some((0.15 + 0.35 * a as f32 / 127.0, 18)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::instrument::{synth::VOICES, Synth};
    use std::collections::{BTreeMap, BTreeSet};

    /// A hand on the pad, read every 4 ms. Checks on every event that the notes stay coherent.
    struct Rig {
        p: Player,
        pad: Pad,
        t: f64,
        on: BTreeSet<u8>,
        /// How far each held key was told to bend.
        bent: BTreeMap<u8, i16>,
        log: Vec<NoteEvent>,
    }

    impl Rig {
        fn new() -> Self {
            let mut r = Rig { p: Player::default(), pad: Pad::default(), t: 0.0, on: BTreeSet::new(), bent: BTreeMap::new(), log: Vec::new() };
            r.run(20);
            r
        }

        fn check(&mut self, events: Vec<NoteEvent>) {
            for e in events {
                match e {
                    NoteEvent::NoteOn { key, velocity } => assert!(key <= 127 && (1..=127).contains(&velocity) && self.on.insert(key), "double on {key}"),
                    NoteEvent::NoteOff { key } => {
                        assert!(self.on.remove(&key), "off without on {key}");
                        self.bent.remove(&key);
                    }
                    NoteEvent::Slide { from, to, .. } => {
                        assert!(self.on.remove(&from) && self.on.insert(to), "slide {from} {to}");
                        self.bent.remove(&from).into_iter().for_each(|c| { self.bent.insert(to, c); });
                    }
                    NoteEvent::Bend { key, cents } => {
                        assert!(self.on.contains(&key), "a bend of {key}, which does not sound");
                        self.bent.insert(key, cents);
                    }
                    _ => {}
                }
                self.log.push(e);
            }
            let held: BTreeSet<u8> = self.p.m.on.iter().filter(|o| o.2 > 0).map(|o| o.1).collect();
            assert_eq!(held, self.on, "what the parts hold is what sounds");
            assert!(self.on.len() <= 7 && self.keys(Part::Bass).len() <= 1 && self.keys(Part::Arp).len() <= 1 && self.keys(Part::Chord).len() <= 3 && self.keys(Part::Lead).len() <= 1 && self.keys(Part::Answer).len() <= 1, "too many notes: {:?}", self.p.m.on);
            let lead = self.keys(Part::Lead);
            assert!(self.bent.iter().all(|b| *b.1 == 0 || lead.contains(b.0)), "only the melody bends: {:?} of {lead:?}", self.bent);
        }

        fn run(&mut self, ms: u32) {
            for _ in 0..ms.div_ceil(4).max(1) {
                self.t += 4.0;
                let e = self.p.step(&self.pad, self.t);
                self.check(e);
            }
        }

        fn stick(&mut self, right: bool, place: f32, r: f32) {
            let a = (90.0 + 45.0 * place).to_radians();
            *(if right { &mut self.pad.right } else { &mut self.pad.left }) = (r * a.cos(), r * a.sin());
        }

        fn push_in(&mut self, right: bool, place: f32, ms: u32) {
            for i in (4..=ms).step_by(4) {
                self.stick(right, place, i as f32 / ms as f32);
                self.run(4);
            }
        }

        fn push(&mut self, right: bool, place: f32) {
            self.push_in(right, place, 8);
        }

        fn centre(&mut self, right: bool) {
            self.stick(right, 0.0, 0.0);
            self.run(100);
        }

        fn button(&mut self, b: u16, on: bool) {
            self.pad.buttons = if on { self.pad.buttons | b } else { self.pad.buttons & !b };
            self.run(4);
        }

        fn tap(&mut self, b: u16) {
            self.button(b, true);
            self.button(b, false);
        }

        /// Both locks, brought to `on`.
        fn hold(&mut self, on: bool) {
            for (b, _) in [L3, R3].into_iter().zip(self.p.locked()).filter(|l| l.1 != on) {
                self.tap(b);
            }
        }

        /// LT pressed to -1, RT to 1; nothing but bends comes of it.
        fn bend(&mut self, by: f32) {
            (self.pad.lt, self.pad.rt) = ((-by).max(0.0), by.max(0.0));
            self.run(4);
        }

        /// Where the melody keys are, in cents: the bends told so far on top of the keys.
        fn pitches(&self) -> Vec<i32> {
            self.keys(Part::Lead).iter().map(|k| *k as i32 * 100 + self.bent.get(k).copied().unwrap_or(0) as i32).collect()
        }

        fn keys(&self, part: Part) -> Vec<u8> {
            let mut k: Vec<u8> = self.p.m.on.iter().filter(|o| o.0 == part && o.2 > 0).map(|o| o.1).collect();
            k.sort_unstable();
            k
        }

        fn take(&mut self) -> Vec<NoteEvent> {
            std::mem::take(&mut self.log)
        }
    }

    const L: bool = false;
    const R: bool = true;

    fn ons(e: &[NoteEvent]) -> Vec<(u8, u8)> {
        e.iter().filter_map(|e| if let NoteEvent::NoteOn { key, velocity } = e { Some((*key, *velocity)) } else { None }).collect()
    }

    fn slides(e: &[NoteEvent]) -> Vec<(u8, u8, u8)> {
        e.iter().filter_map(|e| if let NoteEvent::Slide { from, to, ms } = e { Some((*from, *to, *ms)) } else { None }).collect()
    }

    #[test]
    fn chord_left_melody_right_each_with_its_own_release() {
        let mut r = Rig::new();
        r.push(L, 0.0);
        r.push(R, 2.0);
        r.run(100);
        let mut pcs: Vec<u8> = r.keys(Part::Chord).iter().map(|k| k % 12).collect();
        pcs.sort_unstable();
        assert_eq!((pcs, r.keys(Part::Lead), r.keys(Part::Bass)), (vec![0, 3, 7], vec![77], vec![36]));
        assert!(r.keys(Part::Chord)[2] < 72, "the chord stays under the melody");
        r.centre(L);
        assert_eq!((r.keys(Part::Lead), r.on.len()), (vec![77], 1));
        r.centre(R);
        assert!(r.on.is_empty());
    }

    #[test]
    fn a_flick_is_louder_than_a_slow_push_and_a_stick_resting_off_centre_does_not_soften_it() {
        let touch = |ms| {
            let mut r = Rig::new();
            r.push_in(R, 0.0, ms);
            r.p.right.vel
        };
        let (flick, mid, slow) = (touch(8), touch(120), touch(600));
        assert!(flick > 115 && slow < 45 && mid < flick && mid > slow, "{flick} {mid} {slow}");
        let mut r = Rig::new();
        r.stick(R, 0.0, 0.25);
        r.run(1000);
        r.stick(R, 0.0, 0.95);
        r.run(8);
        assert!(r.p.right.vel > 115);
    }

    #[test]
    fn a_slow_turn_slides_and_noise_on_an_edge_does_not_chatter() {
        let mut r = Rig::new();
        r.push(R, 0.0);
        r.run(100);
        r.take();
        for i in 0..=60 {
            r.stick(R, i as f32 * 0.05, 1.0);
            r.run(8);
        }
        let e = r.take();
        assert_eq!(slides(&e), [(72, 75, SLIDE_MS), (75, 77, SLIDE_MS), (77, 79, SLIDE_MS)]);
        assert_eq!(e.len(), 3, "no new attack");
        for i in 0..500 {
            r.stick(R, 3.5 + 0.12 * (i as f32 * 2.3).sin(), 0.9);
            r.run(4);
        }
        assert!(r.take().is_empty());
    }

    #[test]
    fn aim_repair_jumps_just_after_an_attack() {
        let mut r = Rig::new();
        r.push(R, 0.0);
        r.run(12);
        r.stick(R, 1.0, 1.0);
        r.run(4);
        assert_eq!(slides(&r.take())[0].2, 0);
        r.run(40);
        r.stick(R, 2.0, 1.0);
        r.run(4);
        assert_eq!(slides(&r.take())[0].2, SLIDE_MS);
    }

    #[test]
    fn a_stick_springing_back_plays_no_ghost() {
        for side in [L, R] {
            let mut r = Rig::new();
            for (depth, notes) in [(0.6, false), (0.9, true)] {
                r.push(side, 0.0);
                r.run(100);
                r.stick(side, 0.0, 0.0);
                r.run(8);
                r.take();
                r.stick(side, 4.0, depth);
                r.run(30);
                assert_eq!(!ons(&r.take()).is_empty(), notes, "past {depth}");
                r.centre(side);
            }
        }
    }

    #[test]
    fn the_locks_hold_what_plays_and_what_was_just_let_go() {
        let mut r = Rig::new();
        r.hold(true);
        r.push(L, 0.0);
        r.run(300);
        r.centre(L);
        r.run(500);
        let n = r.on.len();
        assert_eq!(n, 4, "the chord and its bass");
        r.hold(false);
        assert!(r.on.is_empty());
        r.push(L, 0.0);
        r.run(300);
        r.centre(L);
        r.hold(true);
        r.run(500);
        assert_eq!(r.on.len(), n, "a late press");
        r.hold(false);
        assert!(r.on.is_empty());
        r.hold(true);
        r.run(500);
        assert!(r.on.is_empty(), "turning it on and off brings nothing back");
    }

    #[test]
    fn the_locks_keep_one_chord_and_one_melody_note() {
        let mut r = Rig::new();
        r.hold(true);
        r.push(L, 0.0);
        r.centre(L);
        for s in 0..4 {
            r.push(R, s as f32);
            r.run(200);
            r.centre(R);
            assert_eq!(r.keys(Part::Lead).len(), 1);
        }
        for s in 0..8 {
            r.push(L, s as f32);
            r.centre(L);
            assert_eq!((r.keys(Part::Lead).len(), r.keys(Part::Chord).len()), (1, 3));
        }
        r.hold(false);
        assert!(r.on.is_empty());
    }

    #[test]
    fn no_melody_note_rubs_any_chord() {
        for (s, (_, parent, melody)) in STEPS.iter().enumerate() {
            let s = s as u8;
            for c in 0..PLACES {
                let pcs = chord_steps(s, c).map(|k| k % 12);
                let ring: Vec<i32> = (0..PLACES).map(|i| melody_step(s, c, i)).collect();
                for &k in &ring {
                    for k in [k, neighbour(s, c, k, 1), neighbour(s, c, k, -1)] {
                        let pc = k.rem_euclid(12);
                        assert!(pcs.contains(&pc) || !pcs.contains(&(pc + 11).rem_euclid(12)), "scale {s} chord {c} note {k}");
                        assert!(parent.contains(&pc), "outside the key");
                    }
                }
                assert!(ring.windows(2).all(|w| w[1] > w[0]), "not rising");
                assert!(ring[..5].iter().zip(*melody).filter(|(a, b)| a != b).count() <= 1, "too many moved");
                assert!(chord_steps(s, c)[2] - chord_steps(s, c)[0] != 6, "a diminished chord");
            }
        }
        assert_eq!((chord_steps(0, 6), chord_steps(1, 1), chord_steps(2, 2)), ([11, 14, 19], [2, 5, 10], [4, 7, 11]));
        assert_eq!([0, 1, 2, 3, 4, 5].map(|i| chord_steps(3, i)[0]), [0, 3, 5, 7, 10, 12], "Blues: five chords, then the octave");
    }

    #[test]
    fn a_melody_note_that_sounds_never_moves_with_the_chord() {
        // Alone or bent; under the thumb or locked.
        for n in 0..4 * 8 * 2 * 2 {
            let (scale, place, bent, hold, hard) = (n as u8 % 4, n / 4 % 8, n / 32 % 2 == 1, n / 64 == 1, n % 3 == 0);
            let mut r = if hard { sharp() } else { Rig::new() };
            let e = r.p.set(scale, 0, 0);
            r.check(e);
            r.hold(hold);
            r.push(L, 0.0);
            r.push(R, place as f32);
            if hold {
                r.centre(R);
            }
            if bent {
                r.bend(1.0);
            }
            let is = r.pitches();
            for c in [1.0, 4.0, 2.0, 7.0, 5.0, 3.0, 6.0, 0.0] {
                r.stick(L, c, 1.0);
                r.run(60);
                assert_eq!((r.p.left.place, r.pitches()), (c as u8, is.clone()), "scale {scale}, place {place}, bent {bent}");
                r.centre(L);
                r.push(L, c);
                assert_eq!(r.pitches(), is, "struck");
            }
        }
        let mut r = Rig::new();
        r.push(L, 0.0);
        r.push(R, 1.0); // C minor, the melody on E flat
        r.stick(L, 4.0, 1.0);
        r.run(60); // G minor: E flat rubs D
        assert_eq!(r.keys(Part::Lead), [75]);
        r.tap(UP);
        assert_eq!(r.keys(Part::Lead), [87], "the octave moves it");
        r.centre(R);
        r.push(R, 1.0);
        assert_eq!(r.keys(Part::Lead), [86], "the next one fits the chord");
    }

    /// Straight across the ring from place 0 to `to` in `ms`.
    fn cross(r: &mut Rig, to: usize, ms: u32) {
        let at = |i: usize| (place_angle(i as u8).to_radians().cos(), place_angle(i as u8).to_radians().sin());
        for t in (4..=ms).step_by(4) {
            let (a, b, k) = (at(0), at(to), t as f32 / ms as f32);
            r.pad.left = (a.0 + (b.0 - a.0) * k, a.1 + (b.1 - a.1) * k);
            r.run(4);
            assert!(r.p.buzz().is_none() || r.p.left.place as usize == to, "no buzz for a place it crosses");
        }
    }

    #[test]
    fn a_turned_chord_stick_plays_only_the_chord_it_arrives_on() {
        for (hard, ms, to) in [false, true].into_iter().flat_map(|h| [40, 80, 120].into_iter().flat_map(move |ms| (1..4).map(move |to| (h, ms, to)))) {
            let mut r = if hard { sharp() } else { Rig::new() };
            r.push(L, 0.0);
            r.run(400);
            r.take();
            cross(&mut r, to, ms);
            r.run(100);
            let heard: Vec<u8> = r.take().iter().filter_map(|e| match e { NoteEvent::NoteOn { key, .. } | NoteEvent::Slide { to: key, .. } => Some(*key), _ => None }).collect();
            let (now, low) = ([r.keys(Part::Chord), r.keys(Part::Bass)].concat(), bass_key(60 + chord_steps(1, to as u8)[0]));
            assert!(heard.iter().all(|k| now.contains(k)) && r.p.left.place as usize == to && r.keys(Part::Bass) == [low], "sharp {hard}, {to} places in {ms} ms: {heard:?}");
            assert_eq!(heard.len(), if hard { 4 } else { heard.iter().collect::<BTreeSet<_>>().len() }, "once");
        }
        // The petal under the thumb is told at once, the chord comes once it is seen to stay there.
        let mut r = sharp();
        r.push(L, 0.0);
        r.run(400);
        r.take();
        r.stick(L, 3.0, 1.0);
        r.run(16);
        assert_eq!((r.take().len(), r.p.sharp(), r.p.lit().0), (0, Some([Some(3), None]), Some(3)));
        r.run(4);
        assert_eq!((ons(&r.take()).len(), r.p.lit().0), (4, Some(3)));
        r.centre(L);
        r.push(L, 5.0);
        assert_eq!(ons(&r.take()).len(), 4, "a push is immediate");
    }

    /// A thumb goes around the ring from place 0 to `to` in `ms`, starting and stopping gently or all at once: every chord heard, and how
    /// long after the thumb is there the last one starts.
    fn turn(to: f32, ms: u32, gently: bool, x: bool) -> (Vec<u8>, f64) {
        let mut r = Rig::new();
        r.push(L, 0.0);
        if x {
            r.tap(X);
        }
        r.run(400);
        let (from, mut chords, mut at) = (r.t, vec![0], 0.0);
        for t in (4..=ms + 100).step_by(4) {
            let k = (t as f32 / ms as f32).min(1.0);
            r.stick(L, to * if gently { k * k * k * (10.0 - 15.0 * k + 6.0 * k * k) } else { k }, 1.0);
            r.run(4);
            if r.p.left.place != chords[chords.len() - 1] {
                chords.push(r.p.left.place);
                at = r.t - from - ms as f64;
            }
        }
        (chords, at)
    }

    #[test]
    fn a_turn_is_heard_when_the_thumb_slows_down_and_what_a_fast_one_crosses_stays_silent() {
        for (to, ms, chords) in [(1, 80, 2), (1, 250, 2), (1, 600, 2), (2, 80, 2), (4, 120, 2), (4, 160, 2), (4, 2000, 5)] {
            for (gently, latest) in [(true, 0.0), (false, 16.0)] {
                let (heard, at) = turn(to as f32, ms, gently, false);
                println!("{to} places in {ms} ms, {}: chords {heard:?}, the last one {at} ms after the thumb is there", if gently { "gently" } else { "evenly" });
                assert!(heard.len() == chords && heard[chords - 1] == to && at <= latest, "{to} places in {ms} ms, gently {gently}: {heard:?} at {at}");
            }
        }
        // The cascade is struck again by each: it waits for the thumb too.
        for (to, ms) in [(1, 80), (4, 120), (4, 160)] {
            assert_eq!(turn(to as f32, ms, false, true), turn(to as f32, ms, false, false));
        }
    }

    /// The lit petal is the one under the thumb, not the one of the chord that still sounds.
    #[test]
    fn the_petal_follows_the_thumb_at_once() {
        for ms in [600, 250, 100] {
            let mut r = Rig::new();
            r.push(L, 0.0);
            r.run(400);
            let (mut petal, mut chord) = (0, 0);
            for t in 0..8 * ms / 4 {
                let at = t as f32 * 4.0 / ms as f32;
                r.stick(L, at, 1.0);
                r.run(4);
                // Past the edge of a place, and what keeps the thumb on the one before.
                let under = (at + 0.5 - STICKY / 45.0).floor() as u8 % PLACES;
                petal += (r.p.lit().0 != Some(under)) as u32 * 4;
                chord += (r.p.left.place != under) as u32 * 4;
            }
            println!("one place in {ms} ms: the petal is {} ms late, the chord {}", petal / 8, chord / 8);
            assert!(petal <= 8, "{petal}");
        }
    }

    #[test]
    fn a_chord_pushed_off_its_place_and_settling_is_one_chord() {
        for (off, ms, side, hard) in (0..36).map(|n| ([15.0, 25.0, 35.0][n % 3], [40.0, 80.0, 120.0][n / 3 % 3], [1.0, -1.0][n / 9 % 2], n >= 18)) {
            let mut r = if hard { sharp() } else { Rig::new() };
            r.take();
            for u in (4..400).step_by(4).map(|u| u as f32) {
                r.stick(L, 2.0 + side * off * (1.0 - (u / ms).min(1.0)) / 45.0, (u / 30.0).min(1.0));
                r.run(4);
                assert!(u < 16.0 || r.on.len() == 4, "struck as soon as it is pushed");
            }
            let e = r.take();
            assert_eq!((ons(&e).len(), slides(&e).len(), r.p.left.place), (4, 0, 2), "{off} degrees off for {ms} ms, sharp {hard}");
        }
    }

    #[test]
    fn the_triggers_bend_the_melody_alone_as_far_as_the_next_scale_note() {
        for hard in [false, true] {
            let mut r = if hard { sharp() } else { Rig::new() };
            r.push(L, 0.0);
            r.push(R, 0.0);
            r.run(100);
            r.take();
            r.bend(0.05);
            assert!(r.take().is_empty(), "a trigger at rest");
            for (by, cents) in [(1.0, 200), (-1.0, -200), (0.51, 100), (0.0, 0)] {
                r.bend(by);
                assert_eq!(r.take(), [NoteEvent::Bend { key: 72, cents }], "and nothing else moves");
            }
            for i in 0..=100 {
                let was = r.pitches()[0];
                r.bend(i as f32 / 100.0);
                assert!((0..=6).contains(&(r.pitches()[0] - was)), "smooth, whatever the mode");
            }
            (r.pad.lt, r.pad.rt) = (1.0, 1.0);
            r.run(4);
            assert_eq!(r.pitches(), [7200], "both: they cancel");
            r.bend(1.0);
            r.stick(R, 3.0, 1.0); // G over C minor: A flat would rub, so it goes to B flat
            r.run(100);
            assert_eq!(r.pitches(), [8200], "a turn goes on bent");
            r.centre(R);
            r.take();
            r.push(R, 0.0);
            assert!(r.take().ends_with(&[NoteEvent::Bend { key: 72, cents: 200 }]), "struck bent");
            r.pad = Pad::default();
            r.run(100);
            assert!(r.on.is_empty());
        }
    }

    /// At full press the melody is where the stick would have put it for the next note of the scale, in any key, scale and octave.
    #[test]
    fn a_whole_bend_is_the_next_note() {
        for n in 0..4 * 12 * 5 {
            let (mut r, scale) = (Rig::new(), n as u8 % 4);
            let e = r.p.set(scale, (n / 4 % 12) as u8, n / 48 - 2);
            r.check(e);
            r.push(L, (n % 8) as f32);
            for place in 0..8 {
                r.stick(R, place as f32, 1.0);
                r.run(60);
                let step = r.p.melody();
                for by in [-1, 1] {
                    let to = neighbour(scale, r.p.left.place, step, by);
                    r.bend(by as f32);
                    assert_eq!(r.pitches(), [r.p.melody_key(to) as i32 * 100]);
                    r.bend(0.0);
                }
            }
        }
    }

    #[test]
    fn y_dives_once() {
        let mut r = Rig::new();
        for (down, dive) in [(4, 120.0), (400, 400.0)] {
            r.take();
            let start = r.t;
            r.button(Y, true);
            r.run(down - 4);
            r.pad.buttons = 0;
            assert_eq!(r.take(), [NoteEvent::Drop(true)]);
            assert!(!r.p.at_rest() && r.p.held() == [NoteEvent::Drop(true)]);
            while !r.p.at_rest() {
                r.run(4);
            }
            assert_eq!((r.take(), r.t - start - 4.0), (vec![NoteEvent::Stop, NoteEvent::Drop(false)], dive), "a tap still dives");
        }
    }

    /// How sharp and soft change a push, a turn and a locked push of each stick: by the events, and by what is heard.
    #[test]
    fn sharp_and_soft_are_as_clear_on_the_chord_as_on_the_melody() {
        for (slot, what) in ["synth", "recorded"].into_iter().enumerate() {
            for (side, lock) in [(L, L3), (R, R3)] {
                for case in ["flick", "slow push", "turn", "locked push"] {
                    let [normal, hard, gentle] = [0, LB, RB].map(|way| {
                        let mut s = sounds(&format!("ways-{way}"), 0.0).into_iter().nth(slot).unwrap();
                        let mut r = Rig::new();
                        r.tap(way);
                        if case == "turn" || case == "locked push" {
                            r.tap(lock);
                            r.push(side, 0.0);
                            if case == "locked push" {
                                r.stick(side, 0.0, 0.0);
                            }
                            listen(&mut r, &mut s, 400, true);
                        }
                        r.take();
                        let (mut out, mut e, mut first) = (Vec::new(), Vec::new(), None);
                        for i in 0..150 {
                            let (place, depth) = match case {
                                "slow push" => (0.0, (i as f32 / 75.0).min(1.0)),
                                "flick" => (0.0, 1.0),
                                _ => (2.0, 1.0),
                            };
                            r.stick(side, place, depth);
                            r.run(4);
                            let now = r.take();
                            first = first.or((!now.is_empty()).then_some(out.len()));
                            let (mut left, mut right) = ([0.0; 192], [0.0; 192]);
                            now.iter().for_each(|e| s.event(*e));
                            s.render(&mut left, &mut right);
                            out.extend(left);
                            e.extend(now);
                        }
                        // From the first event on: how loud it is at once, and later.
                        let from = first.expect("it plays");
                        let db = |a: usize, b: usize| 20.0 * rms(&out[from + a * 48..from + b * 48]).log10();
                        let top = ons(&e).iter().map(|n| n.1).filter(|v| side || *v < 73 && *v != 70).max().unwrap_or(0);
                        println!("{what}, {} {case}, {way:#05x}: at {} ms, {} struck (velocity {top}), {} eased, {} slides of {} ms; {:.1} dB in the first 30 ms, {:.1} dB at 400", if side { "melody" } else { "chord" }, from / 48, ons(&e).len() - eases(&e).len(), eases(&e).len(), slides(&e).len(), slides(&e).first().map_or(0, |s| s.2), db(0, 30), db(400, 460));
                        (ons(&e).len() - eases(&e).len(), eases(&e).len(), slides(&e).first().map_or(0, |s| s.2), top)
                    });
                    let n = if side { 1 } else { 4 };
                    let top = level(if side { Part::Lead } else { Part::Chord }, 127);
                    match case {
                        "flick" => assert!(normal.0 == n && hard.0 == n && gentle.1 == n),
                        "slow push" => assert!(normal.3 < hard.3 && hard.3 == top && gentle.1 == n && gentle.0 == 0),
                        "turn" => assert!(normal.2 == if side { SLIDE_MS } else { CHORD_SLIDE_MS } && hard.2 == 0 && hard.0 >= n && gentle.2 == SOFT_SLIDE_MS && gentle.0 == 0),
                        _ => assert!(normal.0 == n && hard.0 == n && gentle.0 == 0 && gentle.2 == SOFT_SLIDE_MS),
                    }
                }
            }
        }
    }

    #[test]
    fn a_short_press_leaves_x_on_until_the_next_press() {
        let mut r = Rig::new();
        r.push(L, 0.0);
        r.run(100);
        let plain = r.on.clone();
        let press = |r: &mut Rig, ms: u32| {
            r.pad.buttons = X;
            r.run(ms);
            assert_eq!(r.p.buttons(), X, "on from the press itself");
            r.button(X, false);
        };
        press(&mut r, 248);
        r.run(1000);
        assert!(r.p.buttons() == X && r.on != plain, "just under the limit");
        r.button(X, true);
        assert_eq!((r.p.buttons(), &r.on), (0, &plain), "off on the press");
        r.take();
        r.run(1000);
        r.button(X, false);
        r.run(300);
        assert_eq!((r.take().len(), r.p.buttons(), &r.on), (0, 0, &plain), "that press does nothing else");
        press(&mut r, 252);
        assert_eq!((r.p.buttons(), &r.on), (0, &plain), "just over the limit: it ends with the press");
    }

    #[test]
    fn each_press_on_a_and_b_turns_it_on_or_off_however_long() {
        for (b, first, second) in [A, B].into_iter().flat_map(|b| [4, 1000].into_iter().flat_map(move |f| [4, 1000].map(move |s| (b, f, s)))) {
            let mut r = Rig::new();
            for (ms, on) in [(first, b), (second, 0), (second, b)] {
                r.pad.buttons = b;
                r.run(ms);
                assert_eq!(r.p.buttons(), on, "at the press");
                r.button(b, false);
                r.run(600);
                assert_eq!(r.p.buttons(), on, "and it stays so");
            }
            assert!(r.take().is_empty(), "alone it is only lit");
            // Y, or another window in front, with a finger still on it: off, until it is pressed again.
            for dive in [true, false] {
                r.pad.buttons = b;
                if dive {
                    r.button(Y, true);
                    r.button(Y, false);
                    r.run(200);
                } else {
                    r.run(4);
                    let e = r.p.release_all();
                    r.check(e);
                }
                r.run(400);
                assert_eq!(r.p.buttons(), 0);
                r.button(b, false);
                r.run(400);
                assert_eq!(r.p.buttons(), 0);
                r.tap(b);
                assert_eq!(r.p.buttons(), b);
            }
        }
        let mut r = Rig::new();
        [A, B, X, B].into_iter().for_each(|b| r.tap(b));
        assert_eq!(r.p.buttons(), A | X, "each on its own");
    }

    /// The bass from here on: when each note comes (from `from`) and what it is. There is one at every look, and one only.
    fn bass_line(r: &mut Rig, from: f64, ms: u32) -> Vec<(f64, u8)> {
        let mut line = Vec::new();
        for _ in 0..ms / 4 {
            r.run(4);
            let now = r.keys(Part::Bass);
            assert_eq!(now.len(), 1, "no gap, no pile-up");
            let e = r.take();
            if ons(&e).iter().any(|n| n.0 == now[0]) || slides(&e).iter().any(|s| s.1 == now[0]) {
                line.push((r.t - from, now[0]));
            }
            for k in e.iter().filter_map(|e| if let NoteEvent::NoteOff { key } = e { Some(*key) } else { None }).filter(|k| *k < 50 && !r.on.contains(k)) {
                assert!(e.contains(&NoteEvent::Fade { key: k, ms: WALK_FADE_MS }), "{k} does not ring on under the next one");
            }
        }
        line
    }

    #[test]
    fn a_walks_from_the_root_at_the_speed_and_swing_of_the_cascade() {
        // C minor: C, G, C, G, D (the note over the root), and again. An empty drawing has no rhythm of its own.
        let keys = [36, 43, 48, 43, 38, 36, 43];
        for (speed, drawing) in [(100, "........"), (50, "....3..."), (200, "0......."), (100, "........ swing")] {
            for x in [false, true] {
                let mut r = Rig::new();
                r.p.set_arp_style(drawn(drawing), tempo_of(speed));
                r.tap(A);
                if x {
                    r.tap(X);
                }
                r.take();
                let from = r.t;
                r.stick(L, 0.0, 1.0);
                let ms = ARP_MS * 100.0 / speed as f64;
                // Only the short note swings, on the last pair of columns.
                let last = if drawing.ends_with("swing") { 15.0 + 1.0 / 3.0 } else { 15.0 };
                let line = bass_line(&mut r, from + 4.0, (20.5 * ms) as u32);
                assert_eq!(line.iter().map(|n| n.1).collect::<Vec<_>>(), keys, "cascade {x}");
                for (n, at) in line.iter().zip([0.0, 4.0, 8.0, 12.0, last, 16.0, 20.0]) {
                    assert!((0.0..=4.0).contains(&(n.0 - at * ms)), "at {speed} %, {drawing}, cascade {x}: {line:?}");
                }
                r.stick(L, 0.0, 0.0);
                r.run(4);
                assert!(r.on.is_empty() && r.p.buttons() & A != 0, "it stops with the chord, A stays on");
                r.take();
                r.run(2500);
                assert!(r.take().is_empty());
            }
        }
    }

    /// The bass follows each drawing: its strong places, two times through, with the cascade or without, at the tempo of the song and its swing.
    #[test]
    fn a_walks_on_the_strong_places_of_the_drawing() {
        const BEATS: &[(usize, u8)] = &[(0, 36), (4, 43), (8, 48), (12, 38)];
        const HALVES: &[(usize, u8)] = &[(0, 36), (2, 43), (4, 48), (6, 43), (8, 36), (10, 43), (12, 48), (14, 38)];
        const RAIN: &[(usize, u8)] = &[(0, 36), (2, 43), (6, 48), (8, 43), (10, 36), (14, 38)];
        const PUSHED: &[(usize, u8)] = &[(0, 36), (3, 43), (6, 48), (8, 43), (11, 36), (14, 38)];
        let mut all: Vec<(String, &[(usize, u8)])> = [BEATS, BEATS, HALVES, HALVES, BEATS, PUSHED, BEATS, BEATS, HALVES, RAIN, BEATS].iter().zip(PRESETS).map(|(line, p)| (p.1.text(), *line)).collect();
        all.extend([("0.4..53- swing", RAIN), ("00000000", BEATS), ("05050505 swing 50", HALVES), ("..0..0..", &[(0, 36), (2, 43), (5, 48), (8, 43), (10, 36), (13, 38)])].map(|(d, line)| (d.to_string(), line)));
        for (drawing, want) in all {
            for (x, tempo) in [(false, 81.0), (true, 81.0), (false, TEMPO)] {
                let mut r = Rig::new();
                r.p.set_arp_style(drawn(&drawing), tempo);
                let grid = r.p.style.grid();
                assert_eq!(grid.text(), drawing);
                r.tap(A);
                if x {
                    r.tap(X);
                }
                r.take();
                let from = r.t + 4.0;
                r.stick(L, 0.0, 1.0);
                let col = ARP_MS * (TEMPO / tempo) as f64;
                let line = bass_line(&mut r, from, (31.9 * col) as u32);
                let twice: Vec<_> = want.iter().chain(want).copied().collect();
                assert_eq!(line.iter().map(|n| n.1).collect::<Vec<_>>(), twice.iter().map(|n| n.1).collect::<Vec<_>>(), "{drawing}, cascade {x}: {line:?}");
                for (i, (at, (c, _))) in line.iter().map(|n| n.0).zip(twice).enumerate() {
                    let start = ((i / want.len() * 2 + c / COLS) * COLS) as f64 + grid.start(c % COLS);
                    assert!((-0.1..=8.0).contains(&(at - start * col)), "{drawing}, cascade {x}, {tempo}: note {i} at {at}, not {}", start * col);
                }
            }
        }
    }

    /// A chord struck anywhere in a drawing that runs: its root at once, then the strong places, none too close to the one before, and from
    /// the second first beat at most the line is whole again.
    #[test]
    fn a_chord_struck_in_the_middle_of_a_drawing_joins_its_line() {
        for (drawing, places) in [("01234321", &[0, 4][..]), ("03040504", &[0, 2, 4, 6]), ("0-31-425", &[0, 3, 6]), ("0.4..53- swing", &[0, 2, 6]), ("........", &[0, 4, 7])] {
            let grid = Grid::read(drawing).unwrap();
            let col = ARP_MS * TEMPO as f64 / 81.0;
            for wait in (300..3300).step_by(92) {
                let mut r = Rig::new();
                r.p.set_arp_style(drawn(drawing), 81.0);
                r.tap(A);
                r.tap(X);
                let start = r.t + 4.0;
                r.stick(L, 0.0, 1.0);
                r.run(wait);
                r.take();
                r.stick(L, 5.0, 1.0); // A flat
                let mut line = bass_line(&mut r, start, (50.0 * col) as u32);
                let turned = r.p.left.since - start;
                line.retain(|n| n.0 >= turned);
                line.drain(..line.iter().position(|n| n.1 == 32).expect("the root"));
                assert!(line[0].0 - turned <= SETTLE_MS, "{drawing}, {wait}: {line:?}");
                for w in line.windows(2) {
                    let on = places.iter().any(|&c| ((w[1].0 / col - grid.start(c) + 0.1).rem_euclid(COLS as f64)) < 0.2);
                    let back = drawing == "........" && w[0].1 == 34;
                    assert!(on && (back || w[1].0 - w[0].0 > 1.4 * col), "{drawing}, {wait}: {line:?}");
                }
                // B flat, the way back, comes once in two drawings, right before the root on a first column.
                let roots: Vec<f64> = line.windows(2).filter(|w| w[0].1 == 34).map(|w| {
                    assert!(w[1].1 == 32 && (w[1].0 / col + 0.1).rem_euclid(COLS as f64) < 0.2, "{drawing}, {wait}: {line:?}");
                    w[1].0 / col
                }).collect();
                assert!(roots.len() >= 2 && roots[0] - line[0].0 / col < 33.0 && roots.windows(2).all(|w| (w[1] - w[0] - 16.0).abs() < 0.1), "{drawing}, {wait}: {line:?}");
            }
        }
    }

    /// Another drawing under a held chord: the line goes on in it, one note at a time (`bass_line` checks), none too close to the last, and all
    /// of it ends with the chord.
    #[test]
    fn the_bass_line_takes_up_another_drawing() {
        for x in [false, true] {
            for wait in (100..2100).step_by(52) {
                let mut r = Rig::new();
                r.p.set_arp_style(drawn("54324321"), 81.0);
                r.tap(A);
                if x {
                    r.tap(X);
                }
                r.stick(L, 0.0, 1.0);
                r.run(wait);
                r.take();
                let mut line = Vec::new();
                for drawing in ["0.4..53- swing", "........", "03040504", "0-31-425"] {
                    r.p.set_arp_style(drawn(drawing), 81.0);
                    line.extend(bass_line(&mut r, 0.0, 1000));
                }
                let half = 2.0 * ARP_MS * TEMPO as f64 / 81.0;
                // (Under an empty drawing the way back to the root is one column.)
                let close = line.windows(2).filter(|w| w[1].0 - w[0].0 < half * 0.8).count();
                assert!(line.len() >= 6 && close <= 1, "cascade {x}, {wait}: {line:?}");
                r.stick(L, 0.0, 0.0);
                r.run(4);
                assert!(r.on.is_empty(), "nothing is left");
            }
        }
    }

    #[test]
    fn a_new_chord_has_its_root_at_once_and_the_line_goes_on_on_the_beat() {
        for x in [false, true] {
            for wait in (300..2300).step_by(36) {
                let mut r = Rig::new();
                r.tap(A);
                if x {
                    r.tap(X);
                }
                let start = r.t + 4.0;
                r.stick(L, 0.0, 1.0);
                r.run(wait);
                r.take();
                r.stick(L, 5.0, 1.0); // A flat, which sounds once the thumb is seen to stay
                let mut line = bass_line(&mut r, start, 1700);
                let turned = r.p.left.since - start;
                line.retain(|n| n.0 >= turned);
                let new = line.iter().position(|n| n.1 == 32).expect("the root");
                assert!(line[new].0 - turned <= SETTLE_MS && line[new + 1].1 == 39 && line[new + 2].1 == 44, "{line:?}");
                let beat = 4.0 * ARP_MS;
                let next = if x { (line[new + 1].0 / beat).fract() * beat } else { line[new + 1].0 - line[new].0 - beat };
                assert!((-4.0..=4.0).contains(&next) && line[new + 1].0 - line[new].0 > 1.9 * ARP_MS * 0.5, "cascade {x}, {wait}: {line:?}");
                assert!((line[new + 2].0 - line[new + 1].0 - beat).abs() <= 4.0);
            }
        }
    }

    #[test]
    fn a_goes_with_the_lock_and_off_the_bass_is_the_root_again() {
        // The last note is short under an empty drawing only.
        for (way, drawing, notes) in [0, LB, RB].into_iter().flat_map(|way| [(way, "........", 4), (way, "01234321", 3)]) {
            let mut r = Rig::new();
            r.p.set_arp_style(drawn(drawing), TEMPO);
            r.tap(way);
            r.push(L, 0.0);
            r.tap(L3);
            r.centre(L);
            r.take();
            r.button(A, true); // over a held chord: the root is struck, as loud as the line, and comes in gently with RB
            let e = r.take();
            assert_eq!(ons(&e), [(36, level(Part::Bass, VEL_WALK))]);
            assert!(!e.contains(&NoteEvent::Soft(36)) && eases(&e).iter().any(|e| e.0 == 36) == (way == RB), "{e:?}");
            for _ in 0..475 {
                r.run(4);
                assert!(r.p.buzz().is_none() && r.keys(Part::Chord).len() == 3 && r.keys(Part::Bass).len() == 1, "the pad does not shake with it");
            }
            let e = r.take();
            if way == RB {
                assert!(ons(&e).is_empty() && slides(&e).len() == notes && slides(&e).iter().all(|s| s.2 == SOFT_SLIDE_MS), "soft it glides: {e:?}");
            } else {
                assert!(ons(&e).iter().all(|n| n.1 == level(Part::Bass, VEL_WALK)) && (ons(&e).len(), slides(&e).len()) == if way == 0 && notes == 4 { (3, 1) } else { (notes, 0) }, "the short note is slid to: {e:?}");
            }
            r.button(A, false);
            r.run(600);
            assert_ne!(r.keys(Part::Bass), [36]);
            assert!(!r.take().iter().any(|e| matches!(e, NoteEvent::Soft(_))), "the line is not under the chord");
            r.tap(A);
            assert_eq!(r.keys(Part::Bass), [36], "off");
            assert!(r.take().contains(&NoteEvent::Soft(36)), "and under the chord again");
            r.run(1500);
            assert!(r.take().is_empty());
            r.tap(L3);
            assert!(r.on.is_empty());
        }
    }

    /// The Balance turns the chord, its plain bass and the line of A down together: also when the knob moves, A goes on or off, or a take starts under it.
    #[test]
    fn the_balance_turns_the_walking_bass_with_the_chord() {
        // What the synth makes of the levels it is told.
        fn hear(now: &mut BTreeMap<u8, f32>, e: &[NoteEvent]) {
            for e in e {
                match *e {
                    NoteEvent::NoteOff { key } => _ = now.remove(&key),
                    NoteEvent::Slide { from, to, .. } => _ = now.remove(&from).map(|by| now.insert(to, by)),
                    NoteEvent::Level { key, by } => _ = now.insert(key, by),
                    _ => {}
                }
            }
        }
        for n in 0..12 * 8 {
            let (mut r, mut now, way) = (Rig::new(), BTreeMap::new(), [0, LB, RB][n % 3]);
            r.p.walk_levels = std::array::from_fn(|i| 1.5 + i as f32 / 100.0);
            let e = r.p.set(1, (n / 8) as u8, 0);
            r.check(e);
            r.p.set_arp_style(balanced(65), TEMPO);
            r.tap(way);
            r.tap(A);
            r.push(L, (n % 8) as f32);
            for i in 0..900 {
                match i {
                    300 => r.p.set_arp_style(balanced(100), TEMPO),
                    400 => r.p.set_arp_style(balanced(-50), TEMPO),
                    500 => r.p.set_arp_style(balanced(65), TEMPO),
                    600 | 700 => r.tap(A),
                    650 => r.p.set_arp_style(ArpStyle { bass: 40, ..balanced(65) }, TEMPO),
                    800 => r.p.set_arp_style(ArpStyle { bass: 200, ..balanced(65) }, TEMPO),
                    _ => {}
                }
                r.run(4);
                hear(&mut now, &r.take());
                let (bass, chord) = (r.keys(Part::Bass)[0], r.p.style.level(false));
                let line = if r.p.walk.is_some() { r.p.walk_levels[bass as usize - 31] * chord } else { chord } * (r.p.style.bass as f32 / 100.0);
                let mut taken = BTreeMap::new();
                hear(&mut taken, &r.p.held());
                for heard in [&now, &taken] {
                    let of = |k: u8| heard.get(&k).copied().unwrap_or(1.0);
                    assert!((of(bass) - line).abs() < 1e-6, "case {n}, {i}: the bass at {}, not {line}", of(bass));
                    assert!(r.keys(Part::Chord).iter().all(|k| *k == bass || (of(*k) - chord).abs() < 1e-6), "case {n}, {i}: the chord");
                }
            }
        }
    }

    /// In every key and scale the line is made of notes of the scale, none a semitone over a note of the chord.
    #[test]
    fn the_bass_line_has_no_wrong_note() {
        for n in 0..4 * 12 * 8 {
            let (mut r, scale, key, place) = (Rig::new(), n % 4, n / 4 % 12, n / 48);
            let e = r.p.set(scale as u8, key as u8, 0);
            r.check(e);
            r.tap(A);
            r.push(L, place as f32);
            let heard: BTreeSet<u8> = bass_line(&mut r, 0.0, 2000).iter().map(|b| b.1).collect();
            let pcs = chord_steps(scale as u8, place as u8).map(|s| s % 12);
            for k in heard {
                let pc = (k as i32 - root(key as u8)).rem_euclid(12);
                assert!((31..=54).contains(&k) && (pcs.contains(&pc) || fits(scale as u8, place as u8, pc)), "{k} in key {key}, scale {scale}, place {place}");
            }
        }
    }

    /// What the melody and the answer play in `ms`: when, which key, struck (1), slid to (2) or ended (0).
    fn said(r: &mut Rig, ms: u32) -> Vec<(f64, u8, u8)> {
        let mut out = Vec::new();
        for _ in 0..ms / 4 {
            r.run(4);
            out.extend(r.take().iter().filter_map(|e| match *e {
                NoteEvent::NoteOn { key, .. } => Some((r.t, key, 1)),
                NoteEvent::Slide { to, .. } => Some((r.t, to, 2)),
                NoteEvent::NoteOff { key } => Some((r.t, key, 0)),
                _ => None,
            }));
        }
        out
    }

    /// One melody note on ring place `place`, `ms` long, then the stick is let go for `gap`.
    fn note(r: &mut Rig, place: f32, ms: u32, gap: u32) -> Vec<(f64, u8, u8)> {
        r.stick(R, place, 1.0);
        let mut out = said(r, ms);
        r.stick(R, 0.0, 0.0);
        out.extend(said(r, gap));
        out
    }

    /// `answer` is `phrase` an octave higher, in the same rhythm, once; says how long after the end of the phrase it starts.
    fn answers(phrase: &[(f64, u8, u8)], answer: &[(f64, u8, u8)]) -> f64 {
        let at = |v: &[(f64, u8, u8)], up: u8| v.iter().map(|n| (n.0 - v[0].0, n.1 + up, n.2)).collect::<Vec<_>>();
        assert_eq!(at(answer, 0), at(phrase, 12));
        answer[0].0 - phrase[phrase.len() - 1].0
    }

    #[test]
    fn b_plays_the_phrase_again_once_an_octave_higher() {
        let mut r = Rig::new();
        r.tap(B);
        // One note.
        let one = note(&mut r, 2.0, 200, 340);
        assert_eq!((one.len(), r.keys(Part::Answer).len()), (2, 0));
        assert!((348.0..=356.0).contains(&answers(&one, &said(&mut r, 3000))), "and it does not answer itself");
        assert!(r.on.is_empty() && r.p.at_rest());
        // A turn slides, a breath inside the phrase is not its end.
        let mut phrase = note(&mut r, 0.0, 150, 300);
        r.stick(R, 2.0, 1.0);
        phrase.extend(said(&mut r, 200));
        r.stick(R, 3.0, 1.0);
        phrase.extend(said(&mut r, 200));
        r.stick(R, 0.0, 0.0);
        phrase.extend(said(&mut r, 400));
        assert!(phrase.iter().any(|n| n.2 == 2) && r.p.answer.is_empty(), "after breaths of 300 ms it waits longer");
        let gap = answers(&phrase, &said(&mut r, 3000));
        assert!((440.0..=470.0).contains(&gap), "{gap}");
        // A bad aim mended at once is one note.
        r.stick(R, 0.0, 1.0);
        r.run(20);
        note(&mut r, 1.0, 200, 340);
        assert_eq!(said(&mut r, 3000).iter().map(|n| (n.1, n.2)).collect::<Vec<_>>(), [(87, 1), (87, 0)]);
        // Off: nothing, and what was played then is not answered later.
        r.tap(B);
        note(&mut r, 2.0, 200, 1000);
        r.tap(B);
        assert!(said(&mut r, 2000).is_empty());
    }

    #[test]
    fn a_long_phrase_is_answered_by_its_last_notes() {
        let mut r = Rig::new();
        r.tap(B);
        let phrase: Vec<_> = (0..12).flat_map(|i| note(&mut r, (i % 8) as f32, 100, 100)).collect();
        answers(&phrase[8..], &said(&mut r, 3000));
        // Of more than 4 s, those that fit in; one that lasts longer alone is 4 s long.
        let phrase: Vec<_> = (0..6).flat_map(|i| note(&mut r, i as f32, 900, 100)).collect();
        answers(&phrase[4..], &said(&mut r, 6000));
        note(&mut r, 2.0, 7000, 300);
        let answer = said(&mut r, 6000);
        assert!(answer.len() == 2 && (answer[1].0 - answer[0].0 - 4000.0).abs() <= 4.0, "{answer:?}");
        assert!(r.on.is_empty() && r.p.at_rest());
    }

    #[test]
    fn an_answer_goes_on_under_new_notes_and_the_next_one_takes_its_place() {
        let mut r = Rig::new();
        r.tap(B);
        let phrase: Vec<_> = (0..4).flat_map(|i| note(&mut r, i as f32, 300, 100)).collect();
        r.run(280);
        r.take();
        assert_eq!(r.keys(Part::Answer).len(), 1);
        let both = note(&mut r, 4.0, 200, 340);
        let up: BTreeSet<u8> = phrase.iter().map(|n| n.1 + 12).collect();
        assert!(both.iter().filter(|n| up.contains(&n.1)).count() >= 2, "it goes on: {both:?}");
        let own: Vec<_> = both.into_iter().filter(|n| !up.contains(&n.1)).collect();
        assert_eq!(own.len(), 2);
        let rest = said(&mut r, 3000);
        let first = rest.iter().position(|n| n.1 == own[0].1 + 12).expect("the new answer");
        answers(&own, &rest[first..]);
        assert!(rest[..first].iter().all(|n| up.contains(&n.1)) && r.on.is_empty(), "the old one is over");
    }

    /// The thumb plays the very key of the answer: struck and ended as if it was alone.
    #[test]
    fn an_answer_leaves_its_key_to_the_thumb() {
        let mut r = Rig::new();
        r.tap(B);
        note(&mut r, 0.0, 1000, 600); // C5, answered by C6
        assert_eq!(r.keys(Part::Answer), [84]);
        r.take();
        let own = note(&mut r, 5.0, 100, 100); // C6
        assert_eq!(own.iter().map(|n| (n.1, n.2)).collect::<Vec<_>>(), [(84, 0), (84, 1), (84, 0)]);
        assert!(r.on.is_empty() && r.keys(Part::Answer).is_empty());
        said(&mut r, 3000);
        // The other way: the thumb was there first.
        note(&mut r, 0.0, 100, 200);
        note(&mut r, 0.0, 300, 500); // the first note of the answer is over
        let own = note(&mut r, 5.0, 250, 20); // the second one comes under it
        assert_eq!(own.iter().map(|n| (n.1, n.2)).collect::<Vec<_>>(), [(84, 1), (84, 0)]);
        assert!(r.on.is_empty() && r.keys(Part::Answer).is_empty() && !r.p.reply.silent());
        said(&mut r, 3000);
        assert!(r.on.is_empty() && r.p.at_rest());
    }

    #[test]
    fn an_answer_goes_with_the_chord_of_now_and_the_key() {
        let mut r = Rig::new();
        r.tap(B);
        r.push(L, 0.0);
        r.run(100);
        note(&mut r, 1.0, 100, 100); // E flat over C minor
        note(&mut r, 1.0, 300, 100);
        r.stick(L, 4.0, 1.0); // G minor: E flat rubs D
        r.run(300);
        assert_eq!(r.keys(Part::Answer), [86]);
        r.stick(L, 0.0, 1.0);
        r.run(80);
        r.take();
        let e = said(&mut r, 200);
        assert!(e.iter().any(|n| (n.1, n.2) == (87, 1)), "each note as it comes: {e:?}");
        r.tap(UP);
        assert_eq!(r.keys(Part::Answer).len(), 1);
        assert!(r.keys(Part::Answer)[0] % 12 == 3, "an octave higher the ring is out of reach: the answer is under it");
        r.pad = Pad::default();
        r.run(1000);
        assert!(r.on.is_empty());
    }

    #[test]
    fn a_melody_its_lock_holds_has_not_ended() {
        let mut r = Rig::new();
        r.tap(B);
        r.push(R, 2.0);
        r.tap(R3);
        r.centre(R);
        r.take();
        assert!(said(&mut r, 5000).is_empty() && r.keys(Part::Lead).len() == 1);
        r.tap(R3);
        r.run(400);
        assert_eq!(r.keys(Part::Answer).len(), 1, "the lock let go: it has ended");
        // Caught by the lock just before its answer.
        let mut r = Rig::new();
        r.tap(B);
        note(&mut r, 2.0, 200, 280);
        r.tap(R3);
        r.take();
        assert!(said(&mut r, 2000).is_empty() && r.keys(Part::Lead).len() == 1);
    }

    #[test]
    fn b_off_y_or_another_window_ends_the_answer_at_once() {
        for how in [B, Y, 0] {
            let mut r = Rig::new();
            r.tap(B);
            for i in 0..3 {
                note(&mut r, i as f32, 200, 100);
            }
            r.run(350);
            assert_eq!(r.keys(Part::Answer).len(), 1);
            if how == 0 {
                let e = r.p.release_all();
                r.check(e);
            } else {
                r.button(how, true);
                r.button(how, false);
                r.run(DROP_MS as u32 * (how == Y) as u32);
            }
            assert!(r.on.is_empty() && r.p.buttons() == 0 && r.p.at_rest());
            r.take();
            assert!(said(&mut r, 3000).is_empty());
        }
    }

    /// The stick or the lock holds the chord; sharp or not.
    #[test]
    fn x_makes_the_chord_a_cascade_and_let_go_the_block_is_back() {
        for (hold, hard) in [(false, false), (true, false), (false, true), (true, true)] {
            let mut r = if hard { sharp() } else { Rig::new() };
            r.hold(hold);
            r.push(L, 0.0);
            r.run(100);
            if hold {
                r.centre(L);
            }
            assert_eq!(r.p.kept(), [hold, false], "only the lock holds it");
            let (chord, bass) = (r.keys(Part::Chord), r.keys(Part::Bass));
            r.take();
            let (start, mut heard) = (r.t, Vec::new());
            r.pad.buttons = X;
            assert_eq!(r.p.cascade(), None);
            for _ in 0..500 {
                r.run(4);
                heard.extend(ons(&r.take()).iter().map(|n| (r.t - start - 4.0, n.0, n.1)));
                assert_eq!((r.on.len(), r.keys(Part::Arp).len(), r.keys(Part::Bass)), (2, 1, bass.clone()), "one note at a time over the bass");
            }
            assert_eq!((r.p.kept(), r.p.cascade(), r.p.column(), r.p.lit().0), ([false; 2], Some(1), Some(7), Some(0)), "the petal is lit");
            let up: Vec<u8> = chord.iter().copied().chain(chord.iter().map(|k| k + 12)).collect();
            let want: Vec<u8> = up[..5].iter().chain(up[1..4].iter().rev()).copied().cycle().take(16).collect();
            assert_eq!(heard.iter().map(|h| h.1).collect::<Vec<_>>(), want);
            assert!(heard.iter().enumerate().all(|(i, h)| (0.0..=4.0).contains(&(h.0 - i as f64 * ARP_MS)) && h.2 == 87), "from the press on, at an even pace: {heard:?}");
            r.button(X, false);
            assert_eq!((r.keys(Part::Chord), r.keys(Part::Arp).len(), ons(&r.take()).len()), (chord, 0, 3), "the block is back in the same look");
            r.pad = Pad::default();
            r.run(100);
            r.hold(false);
            assert!(r.on.is_empty());
        }
    }

    /// The strikes of `ms` more: when (from `from`), which key.
    fn strikes(r: &mut Rig, from: f64, ms: u32) -> Vec<(f64, u8)> {
        let mut heard = Vec::new();
        for _ in 0..ms / 4 {
            r.run(4);
            let e = r.take();
            heard.extend(ons(&e).iter().map(|n| (r.t - from, n.0)));
            assert!(ons(&e).iter().all(|n| n.1 == 87 && e.contains(&NoteEvent::Near(n.0, 100)) && !e.contains(&NoteEvent::Soft(n.0))), "under the melody, no accent");
        }
        heard
    }

    /// The key at height `h` over the chord `chord`.
    fn at_height(chord: [i32; 3], h: u8) -> u8 {
        (chord[h as usize % 3] + if h < 3 { 0 } else { 12 }) as u8
    }

    fn preset(name: &str) -> u8 {
        PRESETS.iter().position(|p| p.0 == name).unwrap() as u8
    }

    fn drawn(cols: &str) -> ArpStyle {
        let mut s = ArpStyle::default();
        s.draw(Grid::read(cols).unwrap());
        s
    }

    /// A chord is held and the cascade runs like this.
    fn running(style: ArpStyle) -> Rig {
        let mut r = Rig::new();
        r.p.set_arp_style(style, TEMPO);
        r.push(L, 0.0);
        r.run(100);
        r.tap(X);
        r.run(996);
        r.take();
        r
    }

    /// Each drawing over a minute, at any speed: (ms, height, how long) of its notes in a turn of 1000 ms.
    #[test]
    fn each_preset_plays_its_notes_on_time_and_never_drifts() {
        let even = |h: [u8; 8]| h.iter().enumerate().map(|(i, h)| (i as f64 * 125.0, *h, 125.0)).collect::<Vec<_>>();
        let (long, short) = (500.0 / 3.0, 250.0 / 3.0);
        let want = [
            ("Up and down", even([0, 1, 2, 3, 4, 3, 2, 1])),
            ("Up", even([0, 1, 2, 3, 2, 3, 4, 5])),
            ("Low and high", even([0, 3, 0, 4, 0, 5, 0, 4])),
            ("Zigzag", even([0, 2, 1, 3, 2, 4, 3, 5])),
            ("Gallop", vec![(0.0, 0, 250.0), (250.0, 1, 125.0), (375.0, 2, 125.0), (500.0, 3, 250.0), (750.0, 4, 125.0), (875.0, 5, 125.0)]),
            ("Offbeat", vec![(0.0, 0, 250.0), (250.0, 3, 125.0), (375.0, 1, 250.0), (625.0, 4, 125.0), (750.0, 2, 125.0), (875.0, 5, 125.0)]),
            ("Swing", [0, 1, 2, 3, 4, 3, 2, 1].iter().enumerate().map(|(i, h)| (i as f64 * 125.0 + (i % 2) as f64 * 125.0 / 3.0, *h, if i % 2 == 0 { long } else { short })).collect()),
            ("Falling", even([5, 4, 3, 2, 4, 3, 2, 1])),
            ("Rolling", even([0, 2, 1, 2, 3, 2, 1, 2])),
            ("Raindrops", vec![(0.0, 0, 125.0), (250.0, 4, 125.0), (625.0, 5, 125.0), (750.0, 3, 250.0)]),
            ("Heartbeat", vec![(0.0, 0, 125.0), (125.0, 0, 125.0), (375.0, 4, 125.0), (500.0, 0, 125.0), (625.0, 0, 125.0), (875.0, 5, 125.0)]),
            (".2----.. swing", vec![(long, 2, 750.0 - long)]),
            ("3-------", vec![(0.0, 3, 1000.0)]),
        ];
        assert!(want.iter().map(|w| w.0).take(PRESETS.len()).eq(PRESETS.iter().map(|p| p.0)));
        for (i, (name, notes)) in want.iter().enumerate() {
            let speed = [100, 50, 200, 130][i % 4];
            let style = if i < PRESETS.len() { ArpStyle { preset: i as u8, ..Default::default() } } else { drawn(name) };
            let quick = speed as f64 / 100.0;
            let mut r = Rig::new();
            r.p.set_arp_style(style, tempo_of(speed));
            r.push(L, 0.0);
            r.run(100);
            r.take();
            let chord = r.p.chord_keys();
            r.pad.buttons = X;
            let from = r.t + 4.0;
            // When each note of the cascade starts and ends: the bass sounds already.
            let (mut heard, mut ends) = (Vec::new(), Vec::new());
            for _ in 0..15_000 {
                r.run(4);
                for e in r.take() {
                    match e {
                        NoteEvent::NoteOn { key, .. } => heard.push((r.t - from, key)),
                        NoteEvent::NoteOff { .. } if !heard.is_empty() => ends.push(r.t - from),
                        _ => {}
                    }
                }
                assert!(r.keys(Part::Bass).len() == 1 && r.p.kept() == [false; 2]);
            }
            assert!(heard.len() as f64 >= 60.0 * quick * notes.len() as f64 - 1.0, "{name}: {}", heard.len());
            for (n, (at, key)) in heard.iter().enumerate() {
                let (start, h, len) = notes[n % notes.len()];
                let start = ((n / notes.len()) as f64 * 1000.0 + start) / quick;
                assert!((-0.001..4.001).contains(&(at - start)) && *key == at_height(chord, h), "{name}, note {n}: {key} at {at} for {start}");
                assert!(ends.get(n).is_none_or(|e| (-0.001..4.001).contains(&(e - start - len / quick))), "{name}, note {n} ends at {:?}", ends[n]);
            }
        }
    }

    /// Length and Swing while it runs: from the next step on, and as they were at 100.
    #[test]
    fn length_and_swing_shape_the_run() {
        // (start, how long) of each note.
        let heard = |r: &mut Rig| {
            let mut notes = Vec::<(f64, f64)>::new();
            for _ in 0..500 {
                r.run(4);
                for e in r.take() {
                    match e {
                        NoteEvent::NoteOn { .. } => notes.push((r.t, 0.0)),
                        NoteEvent::NoteOff { .. } if !notes.is_empty() => notes.last_mut().unwrap().1 = r.t - notes.last().unwrap().0,

                        _ => {}
                    }
                }
            }
            notes.pop();
            notes
        };
        let near = |a: f64, b: f64| (a - b).abs() <= 4.001;
        let mut r = running(ArpStyle::default());
        assert!(heard(&mut r).iter().all(|n| near(n.1, 125.0)), "one touches the next");
        r.p.set_arp_style(ArpStyle { length: 20, ..Default::default() }, TEMPO);
        r.run(125);
        r.take();
        let notes = heard(&mut r);
        assert!(notes.len() >= 15 && notes.iter().all(|n| near(n.1, 25.0)) && notes.windows(2).all(|w| near(w[1].0 - w[0].0, 125.0)), "short, at the same pace: {notes:?}");

        // Longer again in the silence of a note: it waits for the next column.
        while r.p.arp.is_some() || !r.p.arp_done {
            r.run(4);
        }
        r.take();
        r.p.set_arp_style(ArpStyle::default(), TEMPO);
        r.run(4);
        assert!(ons(&r.take()).is_empty(), "not struck twice");
        // A long note sounds its share of its whole drawing.
        let mut r = running(ArpStyle { length: 50, ..drawn("0---1---") });
        assert!(heard(&mut r).iter().all(|n| near(n.1, 250.0)));
        // Swing is the drawing's own: from straight to the preset's, and back.
        let mut s = ArpStyle::default();
        s.draw(Grid { swing: 50, ..s.grid() });
        assert_eq!((s.grid().text().as_str(), s.names().last(), s.own_swing()), ("01234321 swing 50", Some(MINE), 0));
        assert_eq!(Grid::read("01234321 swing 50"), Some(s.grid()));
        let notes = heard(&mut running(s));
        assert!(notes.iter().all(|n| near(n.1, 125.0 * 7.0 / 6.0) || near(n.1, 125.0 * 5.0 / 6.0)), "{notes:?}");
        s.draw(Grid { swing: s.own_swing(), ..s.grid() });
        assert_eq!(ArpStyle { before: None, ..s }, ArpStyle::default());
        assert_eq!(ArpStyle { preset: preset("Swing"), ..Default::default() }.own_swing(), 100);
    }

    /// Up to v1.12.1 the arpeggio had a Volume, up to v1.8 it had none: the takes of then keep what they were played with.
    #[test]
    fn a_take_of_an_older_micus_keeps_the_loudness_of_its_steps() {
        for (line, loud) in [("near 5 60", 100), ("near 5 60 40", 40)] {
            let e = (5, NoteEvent::Near(60, loud));
            assert_eq!((super::super::take::read(line), super::super::take::line(e.0, e.1).as_deref()), (Some(e), Some(line)));
        }
        let peak = |loud: u8| {
            let mut s = Synth::new(48_000);
            s.event(NoteEvent::Near(60, loud));
            s.event(NoteEvent::NoteOn { key: 60, velocity: 87 });
            let (mut l, mut r) = (vec![0.0; 9600], vec![0.0; 9600]);
            s.render(&mut l, &mut r);
            l.iter().fold(0.0f32, |m, x| m.max(x.abs()))
        };
        let (full, half, none) = (peak(100), peak(50), peak(0));
        assert!((half / full - 0.5).abs() < 0.1 && none < 1e-4, "{full} {half} {none}");
    }

    fn balanced(balance: i32) -> ArpStyle {
        ArpStyle { balance, ..Default::default() }
    }

    #[test]
    fn the_balance_turns_one_side_down_and_never_raises_the_other() {
        let db = |balance, melody| 20.0 * balanced(balance).level(melody).log10();
        for (balance, chord, melody) in [(-100, 0.0, -23.74), (-50, 0.0, -9.74), (0, 0.0, -3.74), (50, -6.0, -3.74), (100, -20.0, -3.74)] {
            assert!((db(balance, false) - chord).abs() < 0.01 && (db(balance, true) - melody).abs() < 0.01, "{balance}: {} {}", db(balance, false), db(balance, true));
        }
        for b in -100..100 {
            let (chord, melody) = (db(b, false) - db(b + 1, false), db(b + 1, true) - db(b, true));
            assert!((0.0..0.5).contains(&chord) && (0.0..0.5).contains(&melody), "smooth at {b}: {chord} {melody}");
        }
    }

    /// The knob turns under notes that are held: each goes to the level of its stick, none is struck again.
    #[test]
    fn a_held_note_follows_the_balance() {
        let levels = |e: &[NoteEvent]| -> BTreeMap<u8, f32> { e.iter().filter_map(|e| if let NoteEvent::Level { key, by } = e { Some((*key, *by)) } else { None }).collect() };
        let mut r = Rig::new();
        r.push(L, 0.0);
        r.push(R, 2.0);
        r.run(100);
        let (lead, left) = (r.keys(Part::Lead), [r.keys(Part::Chord), r.keys(Part::Bass)].concat());
        assert_eq!((levels(&r.take()), left.len()), (lead.iter().map(|k| (*k, 0.65)).collect(), 4), "in the middle only the melody is told one");
        for (balance, keys) in [(60, &left), (100, &left), (0, &left), (-60, &lead)] {
            r.p.set_arp_style(balanced(balance), TEMPO);
            r.run(4);
            let (e, by) = (r.take(), balanced(balance).level(balance < 0));
            assert!(e.len() == keys.len() && levels(&e) == keys.iter().map(|k| (*k, by)).collect(), "{balance}: {e:?}");
        }
        // What the note slides to, and what a take that starts now is told of it.
        r.push(R, 3.0);
        r.run(100);
        let there = r.keys(Part::Lead);
        assert!(there != lead && levels(&r.take()).is_empty(), "a slide takes its level along");
        assert_eq!(levels(&r.p.held()), there.iter().map(|k| (*k, balanced(-60).level(true))).collect());
        // The arpeggio is on the side of the chord.
        r.centre(R);
        r.p.set_arp_style(balanced(50), TEMPO);
        r.tap(X);
        r.take();
        r.run(1000);
        let e = r.take();
        assert!(ons(&e).len() >= 7 && levels(&e).values().all(|by| *by == balanced(50).level(false)) && ons(&e).iter().all(|n| levels(&e).contains_key(&n.0)), "{e:?}");
    }

    /// The melody lets go of a key the chord holds too: the note goes on as it was struck, it does not jump to the level of the chord.
    #[test]
    fn a_key_both_sticks_hold_stays_on_the_side_that_struck_it() {
        let mut r = Rig::new();
        r.tap(DOWN);
        r.push(L, 0.0);
        r.run(100);
        let both = (0..8).find_map(|place| {
            r.push(R, place as f32);
            r.run(100);
            let key = r.keys(Part::Lead)[0];
            if r.keys(Part::Chord).contains(&key) {
                return Some(key);
            }
            r.centre(R);
            None
        });
        let key = both.expect("a key of the two");
        r.take();
        r.centre(R);
        assert!(r.on.contains(&key) && r.take().is_empty(), "nothing told, nothing cut");
        r.p.set_arp_style(balanced(-100), TEMPO);
        r.run(4);
        assert_eq!(r.take(), [NoteEvent::Level { key, by: balanced(-100).level(true) }]);
    }

    /// The level of a note is a gain and nothing else, whatever the drive, and it moves without a click.
    #[test]
    fn a_level_changes_neither_the_timbre_nor_clicks() {
        use crate::core::instrument::params::index;
        let level = |key, by| NoteEvent::Level { key, by };
        let on = |key| NoteEvent::NoteOn { key, velocity: 100 };
        for slot in [0, 1] {
            let play = |events: &[(usize, NoteEvent)]| {
                let mut s = sounds("level", 0.0).into_iter().nth(slot).unwrap();
                let mut sound = crate::core::instrument::bank_tests::recorded(slot as u8);
                [("drive", 0.6), ("clarity", 1.0), ("volume", 0.3), ("echo", 0.0), ("reverb", 0.0), ("release", 20.0)].into_iter().for_each(|(k, v)| sound.set(index(k), v));
                s.jump_to(sound);
                (0..100).flat_map(|i| {
                    events.iter().filter(|e| e.0 == i).for_each(|e| s.event(e.1));
                    let (mut l, mut r) = ([0.0; 480], [0.0; 480]);
                    s.render(&mut l, &mut r);
                    l
                }).collect::<Vec<f32>>()
            };
            let full = play(&[(0, on(72))]);
            let quiet = play(&[(0, level(72, 0.25)), (0, on(72))]);
            assert!(full.iter().zip(&quiet).all(|(a, b)| (a * 0.25 - b).abs() < 1e-4) && rms(&full) > 0.01, "{slot}: the same wave, lower");
            let moved = play(&[(0, on(72)), (30, level(72, 0.25)), (60, level(72, 1.0))]);
            assert!((rms(&moved[24_000..28_800]) / rms(&full[24_000..28_800]) - 0.25).abs() < 0.01 && (rms(&moved[43_200..]) / rms(&full[43_200..]) - 1.0).abs() < 0.01, "{slot}: heard on the held note");
            assert!(step_of(&moved) <= step_of(&full) * 1.02, "{slot}: no click");
            // It goes with the note where it slides, and ends with it.
            let slide = NoteEvent::Slide { from: 72, to: 74, ms: 45 };
            let (plain, slid) = (play(&[(0, on(72)), (20, slide), (60, NoteEvent::NoteOff { key: 74 }), (60, on(74))]), play(&[(0, level(72, 0.25)), (0, on(72)), (20, slide), (60, NoteEvent::NoteOff { key: 74 }), (60, on(74))]));
            let part = |x: &[f32], a: usize| rms(&x[a..a + 4800]);
            assert!((part(&slid, 19_200) / part(&plain, 19_200) - 0.25).abs() < 0.01 && (part(&slid, 40_000) / part(&plain, 40_000) - 1.0).abs() < 0.01, "{slot}: slid, then struck again");
        }
    }

    /// The settings' text is the drawing; a damaged one is none.
    #[test]
    fn a_grid_reads_back_and_a_damaged_one_is_none() {
        for (_, g) in PRESETS {
            assert_eq!(Grid::read(&g.text()), Some(g));
        }
        for bad in ["", "0123432", "012343211", "01234326", "-1234321", "0.-34321", "01234321swing", "0123432é", "01234321 swing "] {
            assert_eq!(Grid::read(bad), None, "{bad}");
        }
    }

    #[test]
    fn notes_are_put_removed_and_made_longer() {
        let after = |from: &str, f: fn(&mut Grid)| {
            let mut g = Grid::read(from).unwrap();
            f(&mut g);
            assert_eq!(Grid::read(&g.text()), Some(g), "always a drawing");
            g.text()
        };
        assert_eq!(after("0---1-..", |g| g.put(2, 5)), "0-5.1-..", "in a long note: it ends there");
        assert_eq!(after("0---1-..", |g| g.put(0, 5)), "5---1-..", "moved, as long");
        assert_eq!(after("0---1-..", |g| g.put(7, 9)), "0---1-.5");
        assert_eq!(after("0---1-..", |g| g.remove(0)), "....1-..");
        assert_eq!(after("0.......", |g| g.remove(0)), "........");
        assert_eq!(after("0---1-..", |g| g.stretch(0, 2)), "0-..1-..");
        assert_eq!(after("0...1...", |g| g.stretch(0, 8)), "0---1...", "up to the next note");
        assert_eq!(after("0...1... swing", |g| g.stretch(4, 8)), "0...1--- swing");
        assert_eq!(after("0---1...", |g| g.stretch(0, 0)), "0...1...");
        assert_eq!(after("0---1...", |g| g.stretch(2, 8)), "0---1...", "no note starts there");
    }

    /// A drawing on a preset is Mine; the one it replaces is back when the preset is again as it was.
    #[test]
    fn a_preset_changed_by_hand_is_mine_and_mine_is_kept() {
        let mut s = ArpStyle::default();
        let mine = PRESETS.len() as u8;
        s.draw(s.grid());
        assert_eq!((s.preset, s.mine, s.names().count()), (0, None, PRESETS.len()), "nothing changed");
        let first = Grid::read("5.......").unwrap();
        s.draw(first);
        assert_eq!((s.preset, s.mine, s.names().last()), (mine, Some(first), Some(MINE)));
        s.pick(preset("Swing") as usize);
        assert_eq!((s.mine, s.grid()), (Some(first), PRESETS[6].1), "kept");
        let mut g = s.grid();
        g.remove(3);
        s.draw(g);
        assert_eq!((s.preset, s.mine, s.grid().text()), (mine, Some(g), "012.4321 swing".into()), "the uneven pace stays");
        g.put(3, 3);
        s.draw(g);
        assert_eq!((s.preset, s.mine), (preset("Swing"), Some(first)), "undone by hand: both are back");
        s.pick(mine as usize);
        s.draw(PRESETS[6].1);
        assert_eq!((s.preset, s.mine), (mine, Some(PRESETS[6].1)), "Mine changed is Mine, whatever it looks like");
    }

    /// The drawing changes in the middle of a run: the notes follow in the same look, the pace stays.
    #[test]
    fn an_edit_is_heard_at_once_and_the_run_goes_on() {
        for wait in (0..1000).step_by(36) {
            let mut r = running(drawn("0-1-2-3-"));
            r.run(wait);
            r.take();
            let (from, col, chord) = (r.p.arp_from, r.p.arp_col, r.p.chord_keys());
            let edit = |r: &mut Rig, f: &dyn Fn(&mut Grid)| {
                let mut s = r.p.arp_style();
                let mut g = s.grid();
                f(&mut g);
                s.draw(g);
                r.p.set_arp_style(s, TEMPO);
                assert!(r.take().is_empty());
                let e = r.p.step(&r.pad, r.t);
                r.check(e);
                assert_eq!((r.p.arp_from, r.p.arp_col), (from, col), "the same place");
                r.take()
            };
            let head = col - col % 2;
            // Two columns a note: struck there at once, but not a moment after the strike before nor before the next one.
            let since = (col - head) as f64 * ARP_MS + r.t + 4.0 - from.unwrap();
            let e = edit(&mut r, &|g| g.put(head, 5));
            let at_once = (ARP_GAP_MS..=2.0 * ARP_MS - ARP_GAP_MS).contains(&since);
            assert!(slides(&e).is_empty() && ons(&e).len() == at_once as usize && (r.keys(Part::Arp) == [at_height(chord, 5)]) == at_once, "moved, {since} ms after its strike: {e:?}");
            let e = edit(&mut r, &|g| g.remove(head));
            assert!(ons(&e).is_empty() && r.keys(Part::Arp).is_empty() && r.p.cascade().is_none(), "removed: silence");
            assert_eq!(r.p.column(), Some(col as u8), "which runs");
            let e = edit(&mut r, &|g| g.put(col, 4));
            assert!(ons(&e).len() == 1 && r.keys(Part::Arp) == [at_height(chord, 4)], "one put where it plays: heard");
            if col % 2 == 1 {
                edit(&mut r, &|g| g.remove(col));
                let e = edit(&mut r, &|g| { g.put(head, 0); g.stretch(head, col + 1) });
                assert!(ons(&e).is_empty() && r.keys(Part::Arp).is_empty(), "made longer after its end: not struck in the middle");
            }
            // All of it gone, then back: the run never stopped.
            edit(&mut r, &|g| (0..COLS).for_each(|c| g.remove(c)));
            r.take();
            r.run(2000);
            assert!(r.take().is_empty() && r.keys(Part::Bass).len() == 1 && r.p.kept() == [false; 2]);
            r.p.set_arp_style(ArpStyle::default(), TEMPO);
            r.take();
            let t = r.t;
            let heard = strikes(&mut r, t, 1000);
            assert!((8..=9).contains(&heard.len()) && heard.windows(2).skip(1).all(|w| (120.0..=130.0).contains(&(w[1].0 - w[0].0))), "{heard:?}");
            r.centre(L);
            assert!(r.on.is_empty() && r.p.column().is_none(), "no stuck note");
        }
    }

    /// The chord changes under a long note, over a silence, and X or the stick ends either.
    #[test]
    fn a_long_note_follows_the_chord_and_a_silence_ends_as_a_note_does() {
        for (cols, sounds) in [("0-------", 1), ("........", 0)] {
            for end in 0..4 {
                let mut r = running(drawn(cols));
                r.run(300);
                r.take();
                r.stick(L, 3.0, 1.0);
                r.run(20);
                let e = r.take();
                assert_eq!((r.keys(Part::Arp).len(), ons(&e).len(), slides(&e).len()), (sounds, sounds, 1), "only the bass slides");
                assert_eq!(r.keys(Part::Arp), if sounds == 1 { vec![r.p.chord_keys()[0] as u8] } else { vec![] });
                match end {
                    0 => r.centre(L),
                    1 => {
                        r.tap(X);
                        assert_eq!((r.keys(Part::Chord).len(), r.keys(Part::Arp).len(), r.p.column()), (3, 0, None), "the block is back");
                        r.centre(L);
                    }
                    2 => {
                        r.button(Y, true);
                        r.run(200);
                        r.button(Y, false);
                    }
                    _ => {
                        let e = r.p.release_all();
                        r.check(e);
                    }
                }
                assert!(r.on.is_empty() && r.p.column().is_none());
            }
        }
    }

    /// NALO heard a wobble: a step slid to the new chord. It is struck there, whatever the moment and the play, and never twice in a row.
    #[test]
    fn a_turned_chord_strikes_the_cascade_and_never_slides_it() {
        for (play, speed, wait) in [0, LB, RB].into_iter().flat_map(|p| [50, 100, 200].into_iter().flat_map(move |s| (0..250).step_by(12).map(move |w| (p, s, w)))) {
            let mut r = running(ArpStyle::default());
            r.p.tempo = tempo_of(speed);
            r.run(1000);
            r.take();
            if play != 0 {
                r.tap(play);
            }
            r.run(500 + wait);
            r.take();
            let (from, ms) = (r.p.arp_from.unwrap(), ARP_MS * 100.0 / speed as f64);
            let (mut struck, mut sounds) = (Vec::new(), r.keys(Part::Arp));
            r.stick(L, 3.0, 1.0);
            for _ in 0..125 {
                r.run(4);
                let (e, now) = (r.take(), r.keys(Part::Arp));
                assert!(now.len() == 1 && slides(&e).iter().all(|s| r.keys(Part::Bass) == [s.1]), "{e:?}");
                let Some(&(key, _)) = ons(&e).iter().find(|n| n.0 == now[0]) else {
                    assert_eq!(now, sounds, "a new key is struck");
                    continue;
                };
                let since = r.t - r.p.arp_from.unwrap();
                if since >= 4.0 {
                    assert!(e.contains(&NoteEvent::Fade { key: sounds[0], ms: ARP_FADE_MS.into() }) && e.contains(&NoteEvent::Near(key, 100)), "{e:?}");
                }
                assert_eq!(eases(&e).iter().any(|e| e.0 == key), play == RB && since >= 4.0, "Soft: gently");
                struck.push(r.t);
                sounds = now;
            }
            let beats = (r.p.arp_from.unwrap() - from) / ms;
            assert!((beats - beats.round()).abs() < 1e-6, "the pace stays");
            assert!(struck.windows(2).all(|w| w[1] - w[0] >= ARP_GAP_MS - 4.0), "{play} at {speed} %, {wait}: {struck:?}");
        }
        // Round and round, a place in 30 ms or in 60: hardly more strikes than its own.
        for (place, most) in [(30.0, 18), (60.0, 34)] {
            let mut r = running(ArpStyle::default());
            let mut n = 0;
            for t in 0..500 {
                r.stick(L, t as f32 * 4.0 / place, 1.0);
                r.run(4);
                n += ons(&r.take()).iter().filter(|n| r.keys(Part::Arp) == [n.0]).count();
            }
            println!("a place in {place} ms: {n} strikes in 2 s");
            assert!(n <= most, "{n}");
        }
    }

    /// The old step dies away under the new one: no click on an oscillator nor on a recorded sound, no hole, and nothing left of the old one.
    #[test]
    fn a_step_struck_in_the_new_chord_does_not_click() {
        for (name, play) in [("arp-plain", 0), ("arp-soft", RB)] {
            for (what, mut synth) in ["synth", "recorded"].into_iter().zip(sounds(name, 0.0)) {
                let mut r = running(drawn("0-------"));
                if play != 0 {
                    r.tap(play);
                }
                r.centre(L);
                r.take();
                r.push(L, 0.0);
                let steady = listen(&mut r, &mut synth, 400, true);
                r.stick(L, 3.0, 1.0);
                let turned = listen(&mut r, &mut synth, 200, true);
                println!("{name} {what}: steps {} and {}, level {} and {}", step_of(&steady[4800..]), step_of(&turned), rms(&steady[14_400..]), rms(&turned));
                assert!(step_of(&turned) < 2.0 * step_of(&steady), "{name} {what}");
                assert!(turned.chunks(960).all(|x| rms(x) > 0.2 * rms(&steady[14_400..])), "{name} {what}: a hole");
            }
        }
    }

    /// How often the pitch of a bass line turns back within 100 ms: heard as a wobble.
    #[test]
    fn the_walking_bass_does_not_wobble_under_a_turning_chord() {
        for (play, every) in [0, LB, RB].into_iter().flat_map(|p| [140, 230, 330, 610].map(|e| (p, e))) {
            for walk in [false, true] {
                let mut r = running(ArpStyle::default());
                if play != 0 {
                    r.tap(play);
                }
                if walk {
                    r.tap(A);
                }
                let (mut pitch, mut to, mut k) = (r.keys(Part::Bass)[0] as f64, r.keys(Part::Bass)[0] as f64, 1.0);
                let mut way: Vec<(f64, f64)> = Vec::new(); // when a glide began to go this way, and how far it went
                let mut wobbles = 0;
                for i in 0..2500u32 {
                    r.stick(L, (i * 4 / every * 3) as f32, 1.0);
                    r.run(4);
                    let bass = r.keys(Part::Bass)[0];
                    for e in r.take() {
                        match e {
                            NoteEvent::NoteOn { key, .. } if key == bass => (pitch, to) = (key as f64, key as f64),
                            NoteEvent::Slide { to: t, ms, .. } if t == bass => (to, k) = (t as f64, 1.0 - (-3.0 * 4.0 / ms as f64).exp()),
                            _ => {}
                        }
                    }
                    let by = (to - pitch) * k;
                    pitch += by;
                    if by.abs() > 0.02 {
                        match way.last_mut() {
                            Some(w) if w.1.signum() == by.signum() => w.1 += by,
                            last => {
                                wobbles += last.is_some_and(|w| w.1.abs() > 0.3 && r.t - w.0 < 100.0) as u32;
                                way.push((r.t, by));
                            }
                        }
                    }
                }
                println!("play {play}, a chord every {every} ms, walking {walk}: {wobbles} wobbles, {} glides in 10 s", way.len());
                assert!(wobbles <= if play == RB { 2 } else { 0 }, "Soft glides on purpose, and may turn back once in a while");
            }
        }
    }

    /// The next preset starts from the second press; the first one, from on, has given the chord back.
    #[test]
    fn two_quick_presses_on_x_are_the_next_preset_from_off_and_from_on() {
        for (on, gap, down) in [false, true].into_iter().flat_map(|on| [(on, 60, 40), (on, 128, 124), (on, 300, 100), (on, 200, 1000)]) {
            let mut r = running(ArpStyle { preset: preset("Zigzag"), ..Default::default() });
            if !on {
                r.tap(X);
                r.run(1000);
            }
            r.take();
            let block = r.keys(Part::Chord).len();
            assert_eq!(block, if on { 0 } else { 3 });
            let quiet = |r: &Rig, block: bool| assert_eq!((r.keys(Part::Chord).len(), r.keys(Part::Arp).len(), r.on.len()), if block { (3, 0, 4) } else { (0, 1, 2) }, "one or the other, no hole");
            for ms in 0..gap / 4 {
                r.pad.buttons = if ms < 5 { X } else { 0 };
                r.run(4);
                quiet(&r, on);
            }
            assert_eq!((r.p.style.preset, r.p.buttons()), (preset("Zigzag"), if on { 0 } else { X }), "the first press answers at once");
            r.take();
            let from = r.t + 4.0;
            let mut heard = Vec::new();
            for ms in 0..500 {
                r.pad.buttons = if ms < down / 4 { X } else { 0 };
                heard.extend(strikes(&mut r, from, 4));
                quiet(&r, false);
            }
            assert_eq!((r.p.style.preset, r.p.buttons()), (preset("Gallop"), X), "on, however long that press was");
            assert_eq!(heard[0].1 as i32, r.p.chord_keys()[0], "from its first column");
            let starts: Vec<f64> = heard.iter().take(5).map(|h| h.0).collect();
            assert!(starts.iter().zip([0.0, 250.0, 375.0, 500.0, 750.0]).all(|(a, b)| (0.0..=4.0).contains(&(a - b))), "{on} {gap} {down}: {starts:?}");
        }
    }

    #[test]
    fn each_further_quick_press_goes_one_preset_further_and_a_later_one_is_off() {
        for (style, last) in [(ArpStyle::default(), PRESETS.len() - 1), (drawn("5......."), PRESETS.len())] {
            let mut r = Rig::new();
            r.p.set_arp_style(ArpStyle { preset: 0, ..style }, TEMPO);
            r.push(L, 0.0);
            for (i, want) in (0..=last).chain([0, 1]).enumerate() {
                r.tap(X);
                assert_eq!(r.p.style.preset as usize, want, "press {i}");
                r.run(200);
            }
            assert_eq!(r.p.style.mine, style.mine, "the list ends with Mine, if there is one");
            r.run(100);
            r.tap(X); // 308 ms after the one before
            assert_eq!(r.p.style.preset, 1);
            r.run(400);
            assert_eq!((r.p.style.preset, r.p.buttons(), r.keys(Part::Chord).len()), (1, 0, 3));
            r.tap(X);
            r.run(400);
            assert_eq!((r.p.style.preset, r.p.buttons()), (1, X), "the same one when it comes back");
            // The two others take no second press.
            for b in [A, B] {
                r.tap(b);
                r.tap(b);
                assert_eq!((r.p.style.preset, r.p.buttons()), (1, X), "on, then off at once");
            }
        }
    }

    #[test]
    fn one_press_turns_the_cascade_off_at_once_and_a_long_one_ends_with_it() {
        for down in [20, 200, 600] {
            let mut r = running(ArpStyle::default());
            let from = r.t + 4.0;
            r.pad.buttons = X;
            for _ in 0..200 {
                r.run(4);
                if r.t - from >= down as f64 {
                    r.pad.buttons = 0;
                }
                assert_eq!((r.p.cascade(), r.keys(Part::Chord).len(), r.p.buttons()), (None, 3, 0), "{} ms after the press", r.t - from);
            }
        }
        let mut r = running(ArpStyle::default());
        r.tap(X);
        r.run(DOUBLE_MS as u32 - 4);
        assert_eq!(r.p.buttons(), 0);
        r.tap(X); // 304 ms after
        r.run(400);
        assert_eq!((r.p.buttons(), r.p.style.preset, r.keys(Part::Chord).len()), (X, 0, 0), "a press of its own");
        // Long, from off: on while it is down.
        r.tap(X);
        r.run(400);
        r.button(X, true);
        r.run(400);
        assert_eq!(r.keys(Part::Arp).len(), 1);
        r.button(X, false);
        assert_eq!((r.keys(Part::Arp).len(), r.keys(Part::Chord).len()), (0, 3));
    }

    /// Y, another window in front or the pad unplugged between two presses on X.
    #[test]
    fn everything_ends_between_two_presses_and_nothing_comes_back() {
        for dive in [None, Some(4), Some(600)] {
            let mut r = running(ArpStyle { preset: 2, ..Default::default() });
            r.tap(X);
            r.run(100);
            r.take();
            if let Some(ms) = dive {
                r.pad.buttons = Y;
                r.run(ms);
                r.pad.buttons = 0;
                r.run(200);
            } else {
                let e = r.p.release_all();
                r.check(e);
            }
            assert!(r.on.is_empty() && r.p.buttons() == 0);
            r.take();
            r.run(1000);
            assert!(r.take().is_empty() && r.p.at_rest() && r.p.style.preset == 2, "the preset is kept");
            // A press just after is the first of its kind.
            r.tap(X);
            r.run(400);
            assert_eq!((r.p.style.preset, r.p.buttons()), (2, X));
        }
    }

    /// Takes up to v1.7.9 have such steps.
    #[test]
    fn a_step_with_no_accent_is_5_db_softer_whatever_the_sound() {
        for (mut s, what) in sounds("accents", 0.0).into_iter().zip(["synth", "recorded"]) {
            let mut note = |faint: bool| {
                if faint {
                    s.event(NoteEvent::Soft(67));
                }
                s.event(NoteEvent::NoteOn { key: 67, velocity: level(Part::Arp, VEL_ARP) });
                let (mut l, mut r) = (vec![0.0; 6000], vec![0.0; 6000]);
                s.render(&mut l, &mut r);
                s.event(NoteEvent::NoteOff { key: 67 });
                s.event(NoteEvent::Stop);
                s.render(&mut [0.0; 9600], &mut [0.0; 9600]);
                20.0 * rms(&l).log10()
            };
            let (hard, faint) = (note(false), note(true));
            println!("{what}: accent {hard:.1} dB, none {faint:.1} dB");
            assert!((4.0..6.0).contains(&(hard - faint)) && faint > -40.0, "{what}: {hard} {faint}");
        }
    }

    #[test]
    fn the_cascade_follows_the_chord_at_once_and_waits_with_none_held() {
        let mut r = Rig::new();
        r.push(L, 0.0);
        r.button(X, true);
        r.run(300);
        for s in [5.0, 3.0, 4.0] {
            r.stick(L, s, 1.0);
            r.run(20 + ARP_GAP_MS as u32);
            let chord = r.p.chord_keys().map(|k| k as u8 % 12);
            assert!(r.keys(Part::Arp).iter().all(|k| chord.contains(&(k % 12))) && r.keys(Part::Arp).len() == 1, "in the new chord with it");
            r.run(300);
        }
        for (place, held) in [(1.0, 0), (6.0, 700)] {
            r.stick(L, 0.0, 0.0);
            r.run(4);
            assert!(r.on.is_empty() && r.p.cascade().is_none() && r.p.buttons() == X && r.p.lit().0.is_none(), "let go: silence at once, X stays on");
            r.take();
            r.run(1000);
            assert!(r.take().is_empty());
            r.push(L, place);
            assert_eq!((r.keys(Part::Chord).len(), r.keys(Part::Arp), r.keys(Part::Bass).len()), (0, vec![r.p.chord_keys()[0] as u8], 1), "a push starts it from its first step, never as a block");
            r.run(held);
        }
        // Locked, it goes on with no thumb, from chord to chord, until the lock goes.
        r.tap(L3);
        r.centre(L);
        r.take();
        r.run(1000);
        assert_eq!((ons(&r.take()).len(), r.on.len()), (8, 2));
        let from = r.p.arp_from;
        r.push(L, 3.0);
        r.centre(L);
        let beats = (r.p.arp_from.unwrap() - from.unwrap()) / ARP_MS;
        assert!((beats - beats.round()).abs() < 1e-6 && r.on.len() == 2, "a new chord does not start it again");
        r.tap(L3);
        assert!(r.on.is_empty());
        // Off with nothing held: nothing to hear, and the next chord is a block.
        r.button(X, false);
        r.run(400);
        r.push(L, 0.0);
        assert_eq!((r.keys(Part::Chord).len(), r.p.cascade()), (3, None));
        r.centre(L);
        assert!(r.on.is_empty());
    }

    /// Chosen on screen in the middle of a note, at any moment of the run: it goes on from the column it is in.
    #[test]
    fn a_new_preset_and_a_new_speed_go_on_with_the_run() {
        for wait in (0..1000).step_by(28) {
            for (name, speed) in [("Zigzag", 100), ("Falling", 100), ("Up and down", 50), ("Up and down", 80), ("Up and down", 200)] {
                let mut r = running(ArpStyle::default());
                r.run(wait);
                let (col, since) = (r.p.arp_col, r.t - r.p.arp_from.unwrap());
                r.take();
                let style = ArpStyle { preset: preset(name), ..Default::default() };
                r.p.set_arp_style(style, tempo_of(speed));
                let from = r.t;
                let mut heard = strikes(&mut r, from, 1000);
                let (ms, chord) = (ARP_MS * 100.0 / speed as f64, r.p.chord_keys());
                // The note that sounds may be struck at its new height before that.
                let now = style.grid().note(col).unwrap().1;
                if since + heard[0].0 <= ms - ARP_GAP_MS && ArpStyle::default().grid().note(col).unwrap().1 != now {
                    assert_eq!(heard.remove(0).1, at_height(chord, now));
                }
                assert!(heard.len() >= 3);
                for (i, h) in heard.iter().enumerate() {
                    // The run stays on its beat, unless the new one is long past.
                    let beat = if since + 4.0 > 2.0 * ms { 0.0 } else { ms - since };
                    let at = (beat + i as f64 * ms).max(0.0);
                    let key = at_height(chord, style.grid().note((col + 1 + i) % COLS).unwrap().1);
                    assert!((-4.0..=8.0).contains(&(h.0 - at)) && h.1 == key, "{name} at {speed} % after {since} ms, note {i}: {h:?} for {at}");
                }
                r.centre(L);
                assert!(r.on.is_empty());
            }
        }
        // Nothing runs: no note comes of it. What does not exist is the nearest, or the first one.
        let mut r = Rig::new();
        r.p.set_arp_style(ArpStyle { preset: PRESETS.len() as u8, length: 9999, ..Default::default() }, TEMPO);
        assert_eq!(r.p.arp_style(), ArpStyle::default());
        r.run(100);
        assert!(r.take().is_empty());
    }

    #[test]
    fn a_melody_takes_ten_db_of_a_chord_and_five_of_the_cascade() {
        for (x, least) in [(false, 0.29..0.31), (true, 0.55..0.57), (false, 0.29..0.31)] {
            let [mut s, _] = sounds("near", 0.0);
            s.event(NoteEvent::Expression(2.0)); // far too loud: the floor is reached
            let mut r = Rig::new();
            r.push(L, 0.0);
            r.push(R, 2.0);
            r.run(100);
            if x {
                r.tap(X);
            }
            let low = (0..100).map(|_| {
                listen(&mut r, &mut s, 4, true);
                let [melody, under] = s.gains();
                under / melody
            }).fold(1.0, f32::min);
            assert!(least.contains(&low), "cascade {x}: {low}");
        }
    }

    /// The arpeggio passes over the melody's own key: the melody goes on, neither struck again nor cut.
    #[test]
    fn a_key_two_parts_want_ends_with_the_last_one() {
        let mut r = Rig::new();
        r.push(L, 0.0);
        r.push(R, 0.0);
        r.run(20);
        let lead = r.keys(Part::Lead)[0];
        r.take();
        r.button(X, true);
        let mut met = false;
        for _ in 0..400 {
            r.run(4);
            met |= r.keys(Part::Arp) == [lead];
        }
        assert!(met, "the arpeggio never met the melody");
        r.button(X, false);
        assert!(r.log.iter().all(|e| *e != NoteEvent::NoteOff { key: lead }) && r.on.contains(&lead));
        // The other way: the melody comes onto a quiet key, is heard, and leaves it to the chord.
        let mut m = Mix::default();
        m.on(Part::Chord, 72, 100);
        m.on(Part::Lead, 70, 100);
        m.slide(Part::Lead, 70, 72, 45);
        m.off(Part::Lead, 72);
        assert_eq!(m.out, [NoteEvent::NoteOn { key: 72, velocity: level(Part::Lead, 100) }], "all in one step: only what is left of it is told");
        m.out.clear();
        m.off(Part::Chord, 72);
        assert_eq!(m.out.last(), Some(&NoteEvent::NoteOff { key: 72 }));
    }

    #[test]
    fn the_melody_is_struck_harder_than_what_is_under_it() {
        for touch in [VEL_MIN, 80, 127] {
            assert!(level(Part::Lead, VEL_MIN) > level(Part::Arp, touch) && level(Part::Lead, VEL_MIN) > level(Part::Chord, touch));
        }
    }

    #[test]
    fn a_click_locks_its_own_stick_until_the_next_one() {
        for (side, click, count, locked) in [(L, L3, 4, [true, false]), (R, R3, 1, [false, true])] {
            // Clicked with the thumb out, or just after it let go.
            for late in [false, true] {
                let mut r = Rig::new();
                r.push(L, 0.0);
                r.push(R, 0.0);
                r.run(100);
                r.take();
                if !late {
                    r.tap(click);
                    assert!(r.take().is_empty(), "the click itself is not heard");
                }
                r.centre(L);
                r.centre(R);
                if late {
                    r.tap(click);
                }
                r.run(1000);
                assert_eq!((r.on.len(), r.p.locked(), r.p.kept()), (count, locked, locked), "the other hand ended");
                r.take();
                r.push(side, 1.0);
                r.centre(side);
                assert_eq!((ons(&r.take()).len(), r.on.len(), r.p.kept()), (count, count, locked), "the new note takes its place and stays");
                r.push(!side, 2.0);
                r.centre(!side);
                assert_eq!(r.on.len(), count, "the other stick plays as ever");
                r.tap(click);
                assert!(r.on.is_empty() && r.p.locked() == [false; 2]);
            }
        }
    }

    fn soft() -> Rig {
        let mut r = Rig::new();
        r.tap(RB);
        r
    }

    fn eases(e: &[NoteEvent]) -> Vec<(u8, u8)> {
        e.iter().filter_map(|e| if let NoteEvent::Ease { key, ms } = e { Some((*key, *ms)) } else { None }).collect()
    }

    #[test]
    fn sharp_and_soft_turn_each_other_off() {
        let mut r = Rig::new();
        for (b, sharp, soft) in [(LB, true, false), (RB, false, true), (LB, true, false), (LB, false, false), (RB, false, true), (RB, false, false)] {
            r.tap(b);
            assert_eq!((r.p.sharp().is_some(), r.p.soft()), (sharp, soft));
        }
    }

    #[test]
    fn soft_comes_in_gently_and_glides_from_note_to_note() {
        for (side, count) in [(L, 4), (R, 1)] {
            for ms in [8, 600] {
                let mut r = soft();
                r.take();
                let mut buzz = false;
                for i in 1..=ms / 4 {
                    r.stick(side, 0.0, (i * 4) as f32 / ms as f32);
                    r.run(4);
                    buzz |= r.p.buzz().is_some();
                }
                let e = r.take();
                let mut struck: Vec<u8> = ons(&e).iter().map(|n| n.0).collect();
                let mut eased: Vec<u8> = eases(&e).iter().map(|n| n.0).collect();
                struck.sort_unstable();
                eased.sort_unstable();
                assert!(struck.len() == count && struck == eased && eases(&e).iter().all(|n| n.1 == SOFT_IN_MS) && !buzz, "{e:?}");
                assert!(ons(&e).iter().any(|n| n.1 == level(if side { Part::Lead } else { Part::Chord }, VEL_BUTTON)), "a slow push is as loud: {e:?}");
                r.run(200);
                r.stick(side, 2.0, 1.0);
                r.run(100);
                let e = r.take();
                assert!(ons(&e).is_empty() && !slides(&e).is_empty() && slides(&e).iter().all(|s| s.2 == SOFT_SLIDE_MS), "a turn: {e:?}");
                // Locked: a push from the centre glides too, also when the aim is mended at once.
                r.tap(if side { R3 } else { L3 });
                r.centre(side);
                r.take();
                r.push(side, 5.0);
                assert!(r.p.buzz().is_none());
                r.run(12);
                r.stick(side, 6.0, 1.0);
                r.run(100);
                let e = r.take();
                assert!(ons(&e).is_empty() && !slides(&e).is_empty() && slides(&e).iter().all(|s| s.2 == SOFT_SLIDE_MS), "locked: {e:?}");
                assert_eq!((r.on.len(), r.p.kept()), (count, [false; 2]));
                r.centre(side);
                assert_eq!(r.on.len(), count, "and stays in its turn");
            }
        }
    }

    #[test]
    fn soft_leaves_the_cascade_as_it_is() {
        let run = |mut r: Rig| {
            r.push(L, 0.0);
            r.run(300);
            r.take();
            r.pad.buttons = X;
            r.run(1000);
            let e = r.take();
            assert!(eases(&e).is_empty(), "{e:?}");
            ons(&e)
        };
        assert_eq!(run(soft()), run(Rig::new()));
    }

    /// The events of `ms` on the pad, as `synth` plays them.
    fn listen(r: &mut Rig, synth: &mut Synth, ms: u32, gentle: bool) -> Vec<f32> {
        let mut out = Vec::new();
        for _ in 0..ms / 4 {
            r.run(4);
            r.take().into_iter().filter(|e| gentle || !matches!(e, NoteEvent::Ease { .. })).for_each(|e| synth.event(e));
            let (mut left, mut right) = ([0.0; 192], [0.0; 192]);
            synth.render(&mut left, &mut right);
            out.extend(left);
        }
        out
    }

    /// An oscillator and a recorded sound with a long release, and this much echo and reverb.
    fn sounds(name: &str, room: f32) -> [Synth; 2] {
        use crate::core::instrument::{bank_tests::{recorded, sine_bank}, params::index};
        let bank = sine_bank(name, false);
        assert!(bank.load(1));
        [0, 1].map(|slot| {
            let mut sound = recorded(slot);
            [("release", 3000.0), ("echo", room), ("reverb", room)].into_iter().for_each(|(k, v)| sound.set(index(k), v));
            let mut s = Synth::with_bank(48_000, bank.clone());
            s.jump_to(sound);
            s.event(NoteEvent::Hold(true));
            s
        })
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    fn step_of(x: &[f32]) -> f32 {
        x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max)
    }

    #[test]
    fn a_soft_start_has_no_click_and_reaches_the_level_of_a_struck_note() {
        for ((mut a, mut b), what) in sounds("soft-a", 0.0).into_iter().zip(sounds("soft-b", 0.0)).zip(["synth", "recorded"]) {
            let play = |s: &mut Synth, gentle| {
                let mut r = soft();
                r.take();
                r.tap(R3);
                r.stick(R, 0.0, 1.0);
                let start = listen(&mut r, s, 1000, gentle);
                r.stick(R, 0.0, 0.0);
                listen(&mut r, s, 100, gentle);
                r.stick(R, 2.0, 1.0);
                (start, listen(&mut r, s, 1000, gentle))
            };
            let ((soft, glide), (struck, _)) = (play(&mut a, true), play(&mut b, false));
            let end = 24_000..48_000;
            let db = 20.0 * (rms(&soft[end.clone()]) / rms(&struck[end.clone()])).log10();
            let (steady, first) = (step_of(&soft[end.clone()]), step_of(&soft[..12_000]));
            println!("{what}: {db:.2} dB from a struck note, largest step {first:.4} on the way in, {steady:.4} once in");
            assert!(db.abs() < 1.0 && rms(&struck[end.clone()]) > 0.01, "{what}: {db} dB");
            assert!(first < steady * 1.15 && rms(&soft[..960]) < rms(&soft[end.clone()]) * 0.1, "{what}: {first} {steady}");
            let levels: Vec<f32> = glide.chunks(2400).map(|c| rms(c) / rms(&soft[end.clone()])).collect();
            assert!(levels.iter().all(|l| (0.6..1.6).contains(l)) && step_of(&glide) < steady * 2.0, "{what}: the glide {levels:?}");
        }
    }

    #[test]
    fn y_let_go_turns_everything_off_and_nothing_comes_back() {
        for (mut synth, way) in sounds("drop", 0.5).into_iter().zip([LB, RB]) {
            for dive in [4, 600] {
                let mut r = Rig::new();
                r.tap(way);
                for b in [A, B, X, L3, R3] {
                    r.tap(b);
                }
                r.push(L, 0.0);
                r.push(R, 2.0);
                let before = listen(&mut r, &mut synth, 600, true);
                assert!(rms(&before[12_000..]) > 0.01 && r.p.buttons() == A | B | X && r.p.locked() == [true; 2]);
                // B's finger comes down while it dives, and stays.
                r.pad.buttons = Y;
                listen(&mut r, &mut synth, dive, true);
                r.pad.buttons = B;
                let mut wait = 0;
                while r.p.held().contains(&NoteEvent::Drop(true)) {
                    listen(&mut r, &mut synth, 4, true);
                    wait += 4;
                }
                assert!(wait <= DROP_MS as u32 + 4);
                assert!(r.on.is_empty() && r.p.buttons() == 0 && r.p.locked() == [false; 2]);
                assert!(r.p.sharp().is_none() && !r.p.soft(), "sharp and soft too");
                listen(&mut r, &mut synth, 12, true); // the brake's own way back
                let after = listen(&mut r, &mut synth, 1500, true);
                assert!(after.iter().all(|v| v.abs() < 1e-4) && r.on.is_empty(), "something is heard: {}", rms(&after));
                r.button(B, false);
                assert_eq!(r.p.buttons(), 0, "that press is spent");
                r.button(B, true);
                r.centre(L);
                r.centre(R);
                assert!(r.on.is_empty());
                r.push(L, 0.0);
                r.push(R, 2.0);
                assert_eq!((r.on.len(), r.p.buttons()), (5, B), "from the centre, and pressed again");
                assert!(rms(&listen(&mut r, &mut synth, 600, true)[12_000..]) > 0.01);
                r.pad = Pad::default();
                r.run(100);
                let e = r.p.release_all();
                r.check(e);
                listen(&mut r, &mut synth, 4, true);
            }
        }
    }

    #[test]
    fn a_direction_held_steps_again_and_the_octave_stops_at_its_limits() {
        for (b, all) in [(UP, vec![1, 2]), (DOWN, vec![-1, -2]), (RIGHT, vec![1, 2, 3, 4, 5, 6, 7]), (LEFT, vec![11, 10, 9, 8, 7, 6, 5])] {
            let mut r = Rig::new();
            let (start, mut was, mut steps) = (r.t + 4.0, 0, Vec::new());
            r.pad.buttons = b;
            for _ in 0..250 {
                r.run(4);
                let now = if b == UP || b == DOWN { r.p.octave } else { r.p.key as i32 };
                if now != std::mem::replace(&mut was, now) {
                    steps.push((r.t - start, now));
                }
            }
            assert_eq!(steps.iter().map(|s| s.1).collect::<Vec<_>>(), all, "in 1 s: {steps:?}");
            assert!(steps.iter().zip([0.0, 350.0, 460.0, 570.0, 680.0, 790.0, 900.0]).all(|(s, at)| (0.0..=12.0).contains(&(s.0 - at))), "{steps:?}");
            // Let go it stops; a short press is one step; after another window, a finger still on it does nothing.
            r.pad.buttons = 0;
            r.run(1000);
            let e = r.p.set(1, 0, 0);
            r.check(e);
            r.button(b, true);
            r.run(300);
            let one = r.p.tuning();
            r.button(b, false);
            r.run(500);
            assert_eq!((r.p.tuning(), one.1.min(1) + one.2.unsigned_abs() as u8), (one, 1));
            r.button(b, true);
            let there = r.p.tuning();
            let e = r.p.release_all();
            r.check(e);
            r.run(1000);
            assert_eq!(r.p.tuning(), there);
        }
    }

    #[test]
    fn an_octave_or_key_change_moves_what_is_held_at_once() {
        let mut r = Rig::new();
        r.push(R, 0.0);
        r.run(100);
        r.take();
        r.tap(UP);
        r.tap(RIGHT);
        let e = r.p.set(1, 0, 0);
        r.check(e);
        assert_eq!(slides(&r.take()).iter().map(|s| s.1).collect::<Vec<_>>(), [84, 85, 72]);
    }

    fn sharp() -> Rig {
        let mut r = Rig::new();
        r.tap(LB);
        r
    }

    #[test]
    fn sharp_strikes_every_new_direction_with_the_same_force_and_never_slides() {
        let mut r = sharp();
        r.push_in(R, 0.0, 600); // a slow thumb
        r.run(100);
        // Turned without the centre, then noise on an edge.
        for i in 0..=80 {
            r.stick(R, i as f32 * 0.05, 1.0);
            r.run(8);
        }
        let e = r.take();
        assert_eq!(ons(&e), [72, 75, 77, 79, 82].map(|k| (k, 127)));
        assert_eq!((slides(&e).len(), e.iter().filter(|e| !matches!(e, NoteEvent::Level { .. })).count()), (0, 9), "each note ends when the next one starts");
        for i in 0..500 {
            r.stick(R, 4.5 + 0.12 * (i as f32 * 2.3).sin(), 0.9);
            r.run(4);
        }
        assert!(r.take().is_empty(), "no chatter");
        // Chords: the three notes and the bass each time.
        r.centre(R);
        for s in 0..8 {
            r.take();
            r.stick(L, s as f32, 1.0);
            r.run(100);
            let e = r.take();
            assert_eq!((ons(&e).len(), slides(&e).len(), r.on.len()), (4, 0, 4), "chord {s}");
            assert!(ons(&e)[1..].iter().all(|n| n.1 == level(Part::Chord, 127)));
        }
    }

    #[test]
    fn when_sharp_what_a_button_moves_is_struck() {
        let mut r = sharp();
        r.push(L, 0.0);
        r.push(R, 1.0);
        r.run(100);
        r.take();
        r.tap(UP);
        r.tap(RIGHT);
        let e = r.take();
        assert_eq!((ons(&e).len(), slides(&e).len()), (7, 0), "all of it for the octave, which leaves the bass where it is; the notes two chords share go on");
    }

    #[test]
    fn sharp_changes_nothing_until_the_next_move_and_let_go_the_sticks_slide_again() {
        let mut r = Rig::new();
        r.push(L, 0.0);
        r.push_in(R, 0.0, 600);
        r.run(100);
        r.take();
        for on in [true, false, true] {
            r.tap(LB);
            r.run(100);
            assert!(r.take().is_empty() && r.p.sharp().is_some() == on);
        }
        r.stick(R, 1.0, 1.0);
        r.run(100);
        assert_eq!(ons(&r.take()), [(75, 127)]);
        r.tap(LB);
        r.run(100);
        r.stick(R, 2.0, 1.0);
        r.run(4);
        assert_eq!(r.take(), [NoteEvent::Slide { from: 75, to: 77, ms: SLIDE_MS }]);
        r.centre(R);
        r.push_in(R, 0.0, 600);
        assert!(ons(&r.take())[0].1 < 105, "the speed of the thumb counts again");
    }

    #[test]
    fn a_fast_sharp_half_turn_plays_few_notes_and_ends_on_the_last_place() {
        let sweep = |ms: u32| {
            let mut r = sharp();
            r.push(R, 0.0);
            r.run(100);
            r.take();
            for i in (4..=ms).step_by(4) {
                r.stick(R, 4.0 * i as f32 / ms as f32, 1.0);
                r.run(4);
            }
            r.run(60);
            assert_eq!((r.keys(Part::Lead), r.on.len()), (vec![82], 1));
            ons(&r.take()).iter().map(|n| n.0).collect::<Vec<u8>>()
        };
        assert_eq!((sweep(200), sweep(100), sweep(48), sweep(4)), (vec![75, 77, 79, 82], vec![75, 77, 79, 82], vec![75, 79, 82], vec![82]));
    }

    #[test]
    fn a_sharp_stick_springing_back_plays_no_ghost_even_unseen_at_the_centre() {
        for seen in [true, false] {
            let mut r = sharp();
            r.push(R, 0.0);
            r.run(100);
            r.take();
            if seen {
                r.stick(R, 0.0, 0.0);
                r.run(4);
            }
            r.stick(R, 4.0, 0.6);
            r.run(30);
            r.centre(R);
            assert_eq!(r.take(), [NoteEvent::NoteOff { key: 72 }], "{seen}");
        }
    }

    #[test]
    fn locked_and_sharp_keep_one_chord_and_one_melody_note() {
        let mut r = sharp();
        r.hold(true);
        for s in 0..16 {
            r.stick(L, s as f32, 1.0);
            r.stick(R, s as f32 * 3.0, 1.0);
            r.run(60);
            assert_eq!((r.keys(Part::Chord).len(), r.keys(Part::Lead).len(), r.keys(Part::Bass).len()), (3, 1, 1));
        }
        r.centre(L);
        r.centre(R);
        assert_eq!(r.on.len(), 5, "held");
        r.take();
        r.push(R, 0.0);
        assert_eq!((ons(&r.take()).len(), r.on.len()), (1, 5), "the new note takes the place of the held one");
        r.centre(R);
        r.hold(false);
        assert!(r.on.is_empty() && slides(&r.take()).is_empty());
    }

    #[test]
    fn release_all_ends_everything_until_the_sticks_have_been_at_the_centre() {
        for way in [LB, RB] {
            let mut r = Rig::new();
            r.tap(way);
            r.push(L, 0.0);
            r.push(R, 2.0);
            for b in [X, L3, A, B, Y, R3] {
                r.button(b, true);
            }
            r.bend(1.0);
            r.take();
            let e = r.p.release_all();
            r.check(e);
            assert!(r.on.is_empty() && r.take().contains(&NoteEvent::Drop(false)) && r.p.at_rest());
            assert_eq!((r.p.locked(), r.p.sharp().is_some(), r.p.soft()), ([false; 2], false, false), "the locks, sharp and soft are off");
            r.take();
            r.run(300);
            assert!(ons(&r.take()).is_empty(), "the thumbs are still out");
            r.centre(L);
            r.push(L, 0.0);
            assert!(!ons(&r.take()).is_empty());
        }
    }

    #[test]
    fn release_all_turns_the_switches_off_and_a_button_still_down_does_not_stay() {
        for spent in [false, true] {
            let mut r = Rig::new();
            r.push(R, 2.0);
            r.tap(A);
            r.tap(B);
            r.tap(X);
            r.run(400);
            r.button(X, true); // turns it off
            if !spent {
                r.button(X, false);
                r.run(400);
                r.button(X, true); // on again, the finger stays
            }
            let e = r.p.release_all();
            r.check(e);
            assert!(r.on.is_empty() && r.p.at_rest() && r.p.buttons() == 0);
            r.take();
            r.run(40);
            assert_eq!(r.p.buttons(), if spent { 0 } else { X }, "down as before, or turned off by this very press");
            r.button(X, false);
            r.run(1000);
            assert!(r.p.buttons() == 0 && r.take().is_empty());
        }
    }

    #[test]
    fn a_random_hour_leaves_nothing_stuck_and_never_takes_a_held_voice() {
        let mut seed = 1u64;
        let mut rnd = || {
            seed = seed * 48_271 % 2_147_483_647;
            seed as f32 / 2_147_483_647.0
        };
        for n in 0..60 {
            let mut r = Rig::new();
            // The first runs also play a synth: what the parts hold is what its voices hold.
            let mut synth = (n < 3).then(|| Synth::new(8_000));
            let (mut still, mut melody) = (0, (r.pad, r.p.tuning(), r.pitches()));
            for _ in 0..15_000 {
                for side in [L, R] {
                    if rnd() < 0.04 {
                        let depth = if rnd() < 0.3 { rnd() * 0.4 } else { 0.5 + rnd() * 0.5 };
                        r.stick(side, rnd() * 8.0, depth);
                    }
                }
                if rnd() < 0.02 {
                    match (rnd() * 18.0) as usize {
                        16 => r.pad.lt = if rnd() < 0.5 { 0.0 } else { rnd() },
                        17 => r.pad.rt = if rnd() < 0.5 { 0.0 } else { rnd() },
                        b => r.pad.buttons ^= 1 << b,
                    }
                }
                if rnd() < 0.001 {
                    let e = r.p.set((rnd() * 4.0) as u8, (rnd() * 12.0) as u8, (rnd() * 5.0) as i32 - 2);
                    r.check(e);
                }
                r.run(4);
                // The left stick plays on: a melody nobody else touches (for longer than any wait of the right one, or a drop let go) stays where it is.
                let now = (Pad { left: (0.0, 0.0), ..r.pad }, r.p.tuning(), r.pitches());
                still = if (now.0, now.1) == (melody.0, melody.1) { still + 1 } else { 0 };
                assert!(still < 40 || now.2 == melody.2, "the melody moved by itself: {:?} {:?}", melody.2, now.2);
                melody = now;
                let events = r.take();
                assert!(r.p.sharp().is_none() || slides(&events).is_empty() && !r.p.soft(), "a slide when sharp");
                if let Some(s) = &mut synth {
                    events.into_iter().for_each(|e| s.event(e));
                    s.render(&mut [0.0; 32], &mut [0.0; 32]);
                    assert_eq!(s.held(), r.on.iter().copied().collect::<Vec<u8>>(), "of {VOICES} voices");
                }
            }
            r.pad = Pad::default();
            r.run(200);
            r.hold(false);
            r.run(400);
            r.tap(r.p.latched);
            r.run(400);
            assert!(r.on.is_empty() && r.p.at_rest(), "run {n}: stuck {:?}", r.on);
        }
    }
}

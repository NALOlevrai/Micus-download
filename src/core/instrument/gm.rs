//! The instrument list: the setting `instrument` is 0 for the synth's oscillator, 1..=128 for General MIDI program
//! 0..=127 (bank 0) and 129 for the drum kit. Names and groups live here; the sounds come from the bank (`bank.rs`).

/// Value of the drum kit.
pub const KIT: u8 = 129;
/// Highest value.
pub const LAST: u8 = 129;

const PROGRAMS: [&str; 128] = [
    "Acoustic grand piano", "Bright acoustic piano", "Electric grand piano", "Honky-tonk piano", "Electric piano 1", "Electric piano 2", "Harpsichord", "Clavinet",
    "Celesta", "Glockenspiel", "Music box", "Vibraphone", "Marimba", "Xylophone", "Tubular bells", "Dulcimer",
    "Drawbar organ", "Percussive organ", "Rock organ", "Church organ", "Reed organ", "Accordion", "Harmonica", "Tango accordion",
    "Classical guitar", "Steel guitar", "Jazz guitar", "Clean electric guitar", "Muted electric guitar", "Overdriven guitar", "Distorted guitar", "Guitar harmonics",
    "Acoustic bass", "Fingered bass", "Picked bass", "Fretless bass", "Slap bass 1", "Slap bass 2", "Synth bass 1", "Synth bass 2",
    "Violin", "Viola", "Cello", "Contrabass", "Tremolo strings", "Pizzicato strings", "Harp", "Timpani",
    "String section", "Slow strings", "Synth strings 1", "Synth strings 2", "Choir", "Voice oohs", "Synth voice", "Orchestra hit",
    "Trumpet", "Trombone", "Tuba", "Muted trumpet", "French horn", "Brass section", "Synth brass 1", "Synth brass 2",
    "Soprano sax", "Alto sax", "Tenor sax", "Baritone sax", "Oboe", "English horn", "Bassoon", "Clarinet",
    "Piccolo", "Flute", "Recorder", "Pan flute", "Blown bottle", "Shakuhachi", "Whistle", "Ocarina",
    "Square lead", "Saw lead", "Calliope lead", "Chiff lead", "Charang lead", "Voice lead", "Fifths lead", "Bass and lead",
    "New age pad", "Warm pad", "Polysynth pad", "Choir pad", "Bowed pad", "Metallic pad", "Halo pad", "Sweep pad",
    "Rain", "Soundtrack", "Crystal", "Atmosphere", "Brightness", "Goblins", "Echoes", "Sci-fi",
    "Sitar", "Banjo", "Shamisen", "Koto", "Kalimba", "Bagpipe", "Fiddle", "Shanai",
    "Tinkle bell", "Agogo", "Steel drums", "Woodblock", "Taiko drum", "Melodic tom", "Synth drum", "Reverse cymbal",
    "Guitar fret noise", "Breath noise", "Seashore", "Bird tweet", "Telephone ring", "Helicopter", "Applause", "Gunshot",
];

/// The groups, in list order. "Oscillator" is the synth itself.
pub const GROUPS: [&str; 14] = ["Oscillator", "Piano", "Mallets", "Organ", "Guitar", "Bass", "Strings", "Voices", "Brass", "Winds", "World", "Synth", "Drums", "FX"];

/// The name shown for `value` (0 and out-of-range values included).
pub fn name(value: f32) -> &'static str {
    match value.round() as i32 {
        0 => "Synth",
        v @ 1..=128 => PROGRAMS[v as usize - 1],
        129 => "Drum kit",
        _ => "Synth",
    }
}

/// The group of `value`.
pub fn group(value: u8) -> &'static str {
    GROUPS[match value {
        0 => 0,
        1..=8 => 1,
        9..=16 => 2,
        17..=24 => 3,
        25..=32 => 4,
        33..=40 => 5,
        41..=48 | 49..=52 | 56 => 6,
        53..=55 => 7,
        57..=64 => 8,
        65..=80 => 9,
        105..=112 => 10,
        81..=96 => 11,
        113..=120 | KIT => 12,
        _ => 13,
    }]
}

/// Every value in list order: by group, the drum kit first in Drums, else by program.
pub fn list() -> &'static [u8] {
    static LIST: std::sync::LazyLock<Vec<u8>> = std::sync::LazyLock::new(|| {
        let mut v: Vec<u8> = (0..=LAST).collect();
        v.sort_by_key(|&x| (GROUPS.iter().position(|g| *g == group(x)), x != KIT, x));
        v
    });
    &LIST
}

/// The release of each sound at C4 in ms, from the bank file (`bank_real_tests::release_table` prints it): what picking an instrument sets Release to.
const RELEASE_MS: [u16; 129] = [550, 550, 1250, 550, 180, 500, 405, 270, 3151, 6302, 3500, 1000, 4370, 9000, 19996, 1800, 220, 300, 300, 726, 400, 400, 170, 400, 600, 600, 90, 600, 450, 300, 389, 200, 400, 200, 200, 200, 200, 200, 500, 600, 600, 450, 600, 720, 1200, 6000, 9602, 12876, 1300, 1500, 4000, 4000, 1700, 1020, 2101, 17040, 240, 400, 400, 240, 600, 500, 1500, 2000, 300, 300, 300, 300, 400, 280, 400, 300, 500, 500, 300, 200, 600, 400, 599, 300, 300, 200, 3000, 500, 250, 1390, 1000, 150, 1500, 4532, 500, 4999, 5002, 3601, 3800, 6948, 3000, 2200, 3000, 3201, 4000, 4999, 4999, 4000, 5699, 9998, 1250, 2701, 4000, 500, 600, 243, 3819, 1390, 9998, 1000, 9998, 9998, 500, 200, 680, 3000, 4999, 2000, 600, 3000, 4999, 4999, 4000];

/// Release (ms) of instrument `slot` at C4, clamped to the slider: where a recorded sound fades once the key is up.
pub fn release_ms(slot: u8) -> f32 {
    (RELEASE_MS.get((slot as usize).wrapping_sub(1)).copied().unwrap_or(250) as f32).clamp(5.0, 6000.0)
}

/// Gain per instrument that brings each one's reference phrase to about the same loudness (the bank's own levels differ by 38 dB);
/// `bank_real_tests::level_table` prints it.
const LEVEL: [f32; 129] = [87.86, 130.51, 21.01, 180.57, 11.65, 20.03, 32.18, 15.34, 19.49, 17.39, 7.64, 9.71, 16.29, 14.30, 7.80, 48.28, 6.14, 5.22, 12.13, 13.81, 21.87, 15.58, 17.78, 24.81, 16.75, 30.73, 13.04, 3.77, 7.62, 14.56, 28.14, 14.86, 4.63, 3.76, 4.25, 7.73, 6.57, 6.52, 37.13, 9.66, 11.72, 14.82, 6.90, 17.67, 17.14, 12.37, 12.11, 10.70, 16.88, 23.40, 31.09, 32.20, 17.61, 6.48, 14.62, 11.02, 5.97, 2.62, 2.09, 11.41, 4.94, 5.91, 62.48, 53.23, 7.40, 5.76, 8.61, 10.66, 10.86, 15.47, 10.29, 14.11, 12.68, 10.52, 11.91, 11.09, 4.69, 5.27, 2.93, 3.15, 11.84, 11.25, 7.05, 3.93, 3.44, 3.35, 7.36, 13.04, 14.18, 31.83, 6.74, 6.61, 12.56, 18.60, 10.49, 63.83, 12.02, 4.93, 8.73, 20.04, 7.49, 16.41, 19.95, 6.52, 8.40, 5.90, 33.18, 6.79, 8.14, 4.85, 11.72, 7.01, 8.27, 32.72, 4.94, 24.67, 11.80, 16.91, 4.60, 23.02, 6.37, 6.10, 15.54, 3.95, 4.21, 52.03, 13.29, 3.34, 7.56];

/// The gain of instrument `slot` (1 for the oscillator).
pub fn level(slot: u8) -> f32 {
    LEVEL.get((slot as usize).wrapping_sub(1)).copied().unwrap_or(1.0)
}

/// (bank, preset) of the sound `value` in the bank file; `None` for the oscillator.
pub fn address(value: u8) -> Option<(u16, u16)> {
    match value {
        1..=128 => Some((0, value as u16 - 1)),
        KIT => Some((128, 0)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique_and_every_value_has_a_group_in_the_list() {
        let l = list();
        assert_eq!(l.len(), LAST as usize + 1);
        let mut names: Vec<_> = l.iter().map(|&v| name(v as f32)).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), l.len());
        assert_eq!(name(25.0), "Classical guitar");
        assert_eq!(address(25), Some((0, 24)));
        assert_eq!(address(KIT), Some((128, 0)));
        // the groups come out in order, each once
        let mut seen = Vec::new();
        for v in l {
            if seen.last() != Some(&group(*v)) {
                assert!(!seen.contains(&group(*v)), "{} twice", group(*v));
                seen.push(group(*v));
            }
        }
        assert_eq!(seen, GROUPS);
        assert_eq!(l[l.iter().position(|v| group(*v) == "Drums").unwrap()], KIT);
    }
}

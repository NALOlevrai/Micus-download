//! How loud a sung note is next to a keyboard note, through the real Singer and Synth: a fake mic at normal singing levels,
//! the notes the mic view makes from it (velocity from the Singer, Expression from `voice_gain`), the output's RMS and peak.

use super::{
    pitch::tests::{frames, voice},
    sung::{loudness, voice_gain, Ev, Singer},
    NoteEvent, Sound, Synth,
};

const SR: u32 = 48_000;

/// RMS and peak of the middle of a note held for 1.5 s on A3 (the start and the release are left out).
fn level(events: &[NoteEvent]) -> (f32, f32) {
    let mut s = Synth::new(SR);
    s.jump_to(Sound::default());
    events.iter().for_each(|e| s.event(*e));
    let (mut l, mut r) = (vec![0.0; SR as usize * 3 / 2], vec![0.0; SR as usize * 3 / 2]);
    s.render(&mut l, &mut r);
    let mid = &l[SR as usize / 3..SR as usize * 5 / 4];
    ((mid.iter().map(|x| x * x).sum::<f32>() / mid.len() as f32).sqrt(), mid.iter().fold(0.0, |m, x| x.abs().max(m)))
}

/// What the voice view sends for a sung 220 Hz of generator amplitude `amp`: `expression` maps the loudness.
fn sung(amp: f32, expression: impl Fn(f32) -> f32) -> (f32, f32) {
    let f = frames(&voice(1.0, amp, |_| 220.0));
    let mut singer = Singer::default();
    let mut on = None;
    for (i, fr) in f.iter().enumerate() {
        singer.step(i as u64, *fr, 70, |e| {
            if let (Ev::On { velocity, .. }, None) = (e, on) {
                on = Some((velocity, expression(loudness(fr.level()))));
            }
        });
    }
    let (velocity, expr) = on.expect("a note");
    level(&[NoteEvent::Expression(expr), NoteEvent::NoteOn { key: 57, velocity }])
}

fn db(x: f32) -> f32 {
    20.0 * x.log10()
}

#[test]
fn a_normally_sung_note_is_about_as_loud_as_a_keyboard_note_and_loud_singing_does_not_clip() {
    let keyboard = level(&[NoteEvent::NoteOn { key: 57, velocity: 100 }]);
    println!("keyboard note: rms {:.1} dB, peak {:.3}", db(keyboard.0), keyboard.1);
    // Generator amplitudes 0.04 / 0.08 / 0.16 are mic levels of about -34 / -28 / -22 dB rms: soft, normal and loud singing.
    for (name, amp) in [("soft", 0.04), ("normal", 0.08), ("loud", 0.16)] {
        let before = sung(amp, |loud| loud);
        let after = sung(amp, voice_gain);
        println!("{name:>6} singing: before {:+.1} dB, now {:+.1} dB against the keyboard (peak {:.3})", db(before.0 / keyboard.0), db(after.0 / keyboard.0), after.1);
    }
    let normal = db(sung(0.08, voice_gain).0 / keyboard.0);
    assert!(normal.abs() < 1.5, "normal singing is {normal:+.1} dB from the keyboard");
    let (soft, loud) = (sung(0.04, voice_gain).0, sung(0.16, voice_gain).0);
    assert!(soft < sung(0.08, voice_gain).0 && sung(0.08, voice_gain).0 < loud, "louder singing is still louder");
    let worst = sung(0.16, voice_gain);
    println!("loudest singing: rms {:.1} dB, peak {:.3}", db(worst.0), worst.1);
    assert!(worst.1 < 1.0, "peak {} on loud singing", worst.1);
}

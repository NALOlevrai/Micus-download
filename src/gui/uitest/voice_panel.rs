//! The VOICE section of the sound panel: there only while the microphone is on Voice, pinned under the rest; a style picked in its
//! list and a knob drag, one undo step each; the track's audio blocks rendered again in the background when a knob or the instrument
//! changes; the 15 knobs saved, a v1.2.0 song opened with its style's values; a v0.2.60 song whose block held the Voice style (it moves
//! to the track), and the bubble no longer offering it.

use super::{test_dir, tone_file, Setup, T};
use crate::core::{
    edit,
    effects::{VoiceSet, VOICE_KNOBS},
    instrument::params::index,
    session,
};
use crate::gui::{fx_rows, sound_panel::ctl};
use eframe::egui::{Key, Modifiers, Pos2};

fn at(t: &T, id: &str) -> Pos2 {
    ctl(&t.a().ctx, id).unwrap_or_else(|| panic!("the panel did not draw {id}")).center()
}

fn voice(t: &T) -> Option<VoiceSet> {
    t.project().tracks[0].voice
}

/// What the first block was rendered from (the cache's key): the track's voice setting (its key left out) and the instrument's brightness.
fn rendered(t: &T) -> Option<(VoiceSet, f32)> {
    let k = t.project().tracks[0].blocks[0].source.fx_key.as_ref()?.voice.clone()?;
    Some((VoiceSet { tonic: None, ..k.set }, k.sound[index("brightness")]))
}

/// A song with one audio track made a voice track, rendered.
fn song(name: &'static str) -> T {
    let dir = test_dir(name);
    let tone = tone_file(&dir, "voice.wav", 3.0, 44_100, false);
    let mut t = T::new(Setup { name, file: Some(tone), ..Default::default() });
    t.app().doc.as_mut().unwrap().ed.tweak(|p| p.tracks[0].voice = Some(VoiceSet::natural())).unwrap();
    t.app().doc.as_mut().unwrap().ed.end_tweak();
    t.settle();
    t.frames(3);
    t
}

/// The microphone (a silent one) on Voice, or the keyboard.
fn input(t: &mut T, mic: bool) {
    t.app().instr.inputs[1].fake_source(std::sync::Arc::new(vec![0.0; 4800]));
    t.app().instr.input = mic as usize;
    t.frames(3);
}

/// Picks style `i` in the list.
fn pick(t: &mut T, i: usize) {
    let b = at(t, "voice-style");
    t.click(b.x, b.y);
    t.frames(2);
    let line = at(t, &format!("voice-style:{i}"));
    t.click(line.x, line.y);
    t.frames(2);
}

fn shown(t: &T, id: &str) -> bool {
    ctl(&t.a().ctx, id).is_some()
}

#[test]
fn drive_voice_section() {
    let mut t = song("voice-section");
    // On the keyboard the section is not there, and the track sounds the same.
    input(&mut t, false);
    t.check(!shown(&t, "voice") && !shown(&t, "voice-knob:tune") && voice(&t) == Some(VoiceSet::natural()), "Keyboard on a voice track: no VOICE section, the track keeps its voice");
    t.check(!shown(&t, "brightness") && rendered(&t).is_some_and(|(s, _)| s == VoiceSet::natural()), "no sound knob either: Natural does not play the instrument");
    input(&mut t, true);
    t.check(VOICE_KNOBS.iter().all(|k| shown(&t, &format!("voice-knob:{}", k.id))) && shown(&t, "voice-style") && !shown(&t, "voice-style:0"), "Voice: the style's button and the 15 knobs, the list closed");
    let (area, panel) = (ctl(&t.a().ctx, "voice").unwrap(), t.a().instr.panel);
    t.check((area.bottom() - panel.bottom()).abs() < 1.0 && area.height() <= 0.6 * panel.height() + 1.0, format!("it is pinned at the bottom, on 60 % at most ({area} in {panel})"));
    let add = fx_rows::ctl(&t.a().ctx, "add").unwrap();
    t.check(add.bottom() < area.top() && !shown(&t, "name"), "and the rest is above it: the effects, no sound that nothing plays");

    // The list: Escape and a click outside close it, a line sets every knob: one undo step.
    let b = at(&t, "voice-style");
    t.click(b.x, b.y);
    t.frames(2);
    let window = t.a().ctx.content_rect();
    t.check((0..7).all(|i| ctl(&t.a().ctx, &format!("voice-style:{i}")).is_some_and(|r| window.contains_rect(r))), "the seven styles, inside the window");
    t.check((0..6).all(|i| at(&t, "voice-style:6").y < at(&t, &format!("voice-style:{i}")).y), "Normal comes first");
    t.tap(Key::Escape, Modifiers::NONE);
    t.frames(2);
    t.check(!shown(&t, "voice-style:0"), "Escape closed the list");
    t.click(b.x, b.y);
    t.frames(2);
    t.click(add.center().x, panel.top() + 60.0);
    t.frames(2);
    t.check(!shown(&t, "voice-style:0") && voice(&t) == Some(VoiceSet::natural()), "a click outside closed it, nothing changed");
    t.app().instr.list = None;
    t.frames(2);
    let k = at(&t, "voice-knob:amount");
    t.drag(&[(k.x, k.y), (k.x, k.y + 20.0), (k.x, k.y + 50.0)]);
    let before = voice(&t).unwrap();
    t.check(before.amount < 100.0 && VoiceSet { amount: 100.0, ..before } == VoiceSet::natural(), format!("the Amount knob lowered it to {:.0}, nothing else moved", before.amount));
    pick(&mut t, 2);
    t.settle();
    t.check(voice(&t) == Some(VoiceSet::of(2, 100.0)), format!("Choir set all the knobs ({:?})", voice(&t)));
    t.check(rendered(&t).is_some_and(|(s, _)| s.style == 2), "and the block was rendered again with it");
    t.frames(2);
    let ear = t.a().live.current_voice();
    t.check(ear == Some((VoiceSet { tonic: crate::core::instrument::render::tonic(&t.project().tracks[0]), ..VoiceSet::of(2, 100.0) }, t.project().tracks[0].instrument.sound)), format!("the ear hears the voice with the track's setting and instrument ({:?})", ear.map(|e| e.0)));
    t.ctrl(Key::Z);
    t.check(voice(&t) == Some(before), "one Ctrl+Z gave the pick back");
    t.ctrl(Key::Z);
    t.check(voice(&t) == Some(VoiceSet::natural()), "one more gave the knob drag back");
    pick(&mut t, 2);

    // A new knob keeps the style and is one undo step; the render waits for the release. A double-click is the style's value.
    let k = at(&t, "voice-knob:pitch");
    t.drag(&[(k.x, k.y), (k.x, k.y - 28.0), (k.x, k.y - 30.0)]);
    let v = voice(&t).unwrap();
    t.check(v.pitch > 2.0 && v.pitch.fract() == 0.0 && VoiceSet { pitch: 0.0, ..v } == VoiceSet::of(2, 100.0), format!("Pitch went to {:+} semitones, the rest is Choir's", v.pitch));
    t.settle();
    t.check(rendered(&t).is_some_and(|(s, _)| s == v), "the block follows the knob once released");
    t.ctrl(Key::Z);
    t.check(voice(&t) == Some(VoiceSet::of(2, 100.0)), "one Ctrl+Z gave the knob drag back");
    t.ctrl(Key::Y);
    let k = at(&t, "voice-knob:pitch");
    t.click(k.x, k.y);
    t.click(k.x, k.y);
    t.check(voice(&t) == Some(VoiceSet::of(2, 100.0)), "a double-click is the style's value");
    t.settle();

    // Robot sings with the track's instrument: its knobs are there, on the keyboard too, and one renders the voice again.
    pick(&mut t, 3);
    t.settle();
    input(&mut t, false);
    t.check(shown(&t, "brightness") && !shown(&t, "voice"), "the instrument's knobs do not hang on the section");
    let before = rendered(&t).unwrap();
    let c = at(&t, "brightness");
    t.wheel(c.x, c.y, 8.0, Modifiers::NONE);
    t.pointer(c.x - 120.0, c.y, None);
    t.settle();
    let after = rendered(&t).unwrap();
    t.check(after.1 != before.1, format!("Brightness {:.2} -> {:.2} rendered the voice again", before.1, after.1));

    // The 15 values are saved and restored.
    let mut odd = VoiceSet::of(3, 100.0);
    odd.knobs().into_iter().enumerate().for_each(|(n, v)| *v = n as f32 - 7.0);
    let odd = odd.clamped();
    t.app().doc.as_mut().unwrap().ed.tweak(|p| p.tracks[0].voice = Some(odd)).unwrap();
    t.app().doc.as_mut().unwrap().ed.end_tweak();
    t.settle();
    t.app().autosave(true);
    let back = session::restore(&t.session()).unwrap().unwrap();
    t.check(back.project.tracks[0].voice == Some(odd), "a saved song keeps the 15 knobs");
    t.finish();
}

/// The section is there on Voice before the first take, on a track with no voice setting yet.
#[test]
fn drive_voice_section_before_the_first_take() {
    let mut t = song("voice-first");
    t.app().doc.as_mut().unwrap().ed.tweak(|p| p.tracks[0].voice = None).unwrap();
    t.app().doc.as_mut().unwrap().ed.end_tweak();
    input(&mut t, true);
    t.check(voice(&t).is_none() && shown(&t, "voice-style") && shown(&t, "voice-knob:width"), "Voice chosen, no take yet: the section is there");
    pick(&mut t, 5);
    t.check(voice(&t) == Some(VoiceSet::of(5, 100.0)), "a style picked now is the track's");
    t.finish();
}

/// Normal picked in the list: the block sounds as it was recorded, and the song opens with it.
#[test]
fn drive_normal_gives_the_take_back_and_is_saved() {
    let mut t = song("voice-normal");
    input(&mut t, true);
    let sound = |t: &T| {
        let b = &t.project().tracks[0].blocks[0];
        b.source.data.iter().map(|c| c[b.start as usize..(b.start + b.len) as usize].to_vec()).collect::<Vec<_>>()
    };
    let natural = sound(&t);
    pick(&mut t, 6);
    t.settle();
    t.check(voice(&t) == Some(VoiceSet::of(6, 100.0)), format!("Normal is the track's ({:?})", voice(&t)));
    let normal = sound(&t);
    t.app().doc.as_mut().unwrap().ed.tweak(|p| p.tracks[0].voice = None).unwrap();
    t.app().doc.as_mut().unwrap().ed.end_tweak();
    t.settle();
    t.check(normal != natural && normal == sound(&t), "it sounds as the take with no voice setting, sample for sample");
    pick(&mut t, 6);
    t.settle();
    t.app().autosave(true);
    let back = session::restore(&t.session()).unwrap().unwrap().project;
    t.check(back.tracks[0].voice == Some(VoiceSet::of(6, 100.0)), format!("it opens as Normal ({:?})", back.tracks[0].voice));
    t.finish();
}

/// A song saved by v1.2.0 (its voice settings hold only the style, Tune, Harmony and Amount) opens with its style's values, and
/// its rendered voice is still the right one.
#[test]
fn drive_a_v1_2_0_song_opens_with_its_style_s_knobs() {
    let mut t = song("voice-v120");
    input(&mut t, true);
    pick(&mut t, 5);
    t.settle();
    t.app().autosave(true);
    let (saved, p) = (t.session(), t.project().clone());
    let index = saved.join(session::INDEX);
    let mut v: toml::Value = toml::from_str(&std::fs::read_to_string(&index).unwrap()).unwrap();
    let cut = forget_new_knobs(&mut v);
    std::fs::write(&index, toml::to_string(&v).unwrap()).unwrap();
    t.check(cut >= 2, format!("the song's file is as v1.2.0 wrote it (the track's voice and its cache's: {cut})"));
    let back = session::restore(&saved).unwrap().unwrap().project;
    t.check(back.tracks[0].voice == Some(VoiceSet::of(5, 100.0)), format!("it opens as Deep ({:?})", back.tracks[0].voice));
    let of = |p: &crate::core::model::Project| p.tracks[0].blocks[0].source.fx_key.clone();
    t.check(of(&back).is_some() && of(&back) == of(&p), "and its rendered voice is up to date");
    t.finish();
}

/// Takes the knobs v1.2.0 did not have out of every voice setting of `v`; how many it found.
fn forget_new_knobs(v: &mut toml::Value) -> usize {
    match v {
        toml::Value::Table(m) if m.contains_key("style") && m.contains_key("tune") => {
            m.retain(|k, _| ["style", "tune", "harmony", "amount", "tonic"].contains(&k));
            1
        }
        toml::Value::Table(m) => m.iter_mut().map(|(_, v)| v).map(forget_new_knobs).sum(),
        toml::Value::Array(a) => a.iter_mut().map(forget_new_knobs).sum(),
        _ => 0,
    }
}

#[test]
fn drive_old_voice_style_moves_to_the_track() {
    let t = song("voice-old");
    let saved = t.session();
    // A v0.2.60 song: no voice on the track, the Voice style on the block.
    let mut old = edit::set_fx(t.project(), &[(0, 0)], |f| f.chain.set("voice-style", vec![2.0, 80.0])).expect("a step to add").project;
    old.tracks[0].voice = None;
    session::save(&saved, &Default::default(), &old, std::iter::empty(), std::iter::empty()).unwrap();
    let back = session::restore(&saved).unwrap().unwrap();
    let track = &back.project.tracks[0];
    t.check(track.voice == Some(VoiceSet::of(2, 80.0)), format!("the block's Voice style is the track's now ({:?})", track.voice));
    t.check(track.blocks[0].fx.as_ref().is_none_or(|f| f.chain.get("voice-style").is_none()), "and left the block's chain");
    t.finish();
}

#[test]
fn drive_voice_style_is_not_an_effect_of_a_block() {
    let mut t = song("voice-bubble");
    let (d, p) = (t.doc(), t.project());
    let b = &p.tracks[0].blocks[0];
    let (x, y) = (d.wave.area.left() + crate::gui::tracks::HEADER_W + (((b.offset + b.len / 2) as f64 - d.wave.view.start) / d.wave.view.fpp) as f32, d.wave.lane_top(p, 0) + 40.0);
    t.right_click(x, y);
    let add = fx_rows::ctl(&t.a().ctx, "add").expect("the + Effect line").center();
    t.click(add.x, add.y);
    t.check(fx_rows::ctl(&t.a().ctx, "chip:speed").is_some() && fx_rows::ctl(&t.a().ctx, "chip:voice-style").is_none(), "+ Effect offers Speed but no Voice style");
    t.finish();
}

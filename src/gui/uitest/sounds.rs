//! The Library as GUI tests, with fake results: Ctrl+F, no key, a search that fails once, the
//! mini waveforms, listening (click on the wave, on the name), a double-click that adds nothing, adding by drag with one undo step,
//! the credits file. No network: previews are tones, downloads write a WAV (see `gui/sfx.rs`).

use super::{drive::fingerprint, test_dir, tone_file, Setup, T};
use crate::core::freesound::{Hit, CREDITS};
use crate::gui::{settings_win::Tab, tracks, Action};
use eframe::egui::{Event, Key};

fn hit(id: u64, name: &str, secs: f64) -> Hit {
    Hit {
        id,
        name: name.into(),
        secs,
        user: "somebody".into(),
        license: "https://creativecommons.org/licenses/by/4.0/".into(),
        url: format!("https://freesound.org/people/somebody/sounds/{id}/"),
        lq: format!("https://cdn.freesound.org/previews/{id}-lq.mp3"),
        hq: format!("https://cdn.freesound.org/previews/{id}-hq.mp3"),
    }
}

fn results() -> Vec<Hit> {
    vec![hit(1, "Door slam.wav", 1.0), hit(2, "A very long name for a very short sound that must be cut with dots.wav", 1.0), hit(3, "Ten minute drone", 600.0)]
}

/// The row of result `id`: (row, wave).
fn row(t: &T, id: u64) -> (eframe::egui::Rect, eframe::egui::Rect) {
    t.a().sfx.rows.iter().find(|r| r.0 == id).map(|r| (r.1, r.2)).expect("the row is on screen")
}

#[test]
fn drive_sounds() {
    let dir = test_dir("sounds");
    let tone = tone_file(&dir, "six.wav", 6.0, 44_100, false);
    let mut t = T::new(Setup { name: "sounds", panel: true, file: Some(tone), ..Default::default() });
    // 1: Ctrl+F unfolds the panel and puts the keyboard in the Library's search field.
    t.app().settings.songs_folded = true;
    t.ctrl(Key::F);
    t.check(!t.a().settings.songs_folded, "Ctrl+F unfolds the panel");
    t.frames(2);

    // 2: no key: Settings opens on API keys.
    t.act(Action::KeysSettings);
    t.check(t.a().settings_win.as_ref().is_some_and(|w| w.tab == Tab::Keys), "Without a key, the button opens Settings at API keys");
    t.app().settings_win = None;

    // 3: a key, Ctrl+F puts the keyboard in the field, Enter searches; the (fake) network fails and says so once.
    t.app().settings.freesound_key = "test-key".into();
    t.frames(2);
    t.ctrl(Key::F);
    t.frames(2);
    t.check(t.a().ctx.egui_wants_keyboard_input(), "Ctrl+F gives the keyboard to the search field");
    t.h.input_mut().events.push(Event::Text("door".into()));
    t.frame();
    t.tap(Key::Enter, Default::default());
    t.check(t.a().sfx.searching() || t.a().status.is_some(), "Enter starts a search");
    let ok = t.until(5000, |a| !a.sfx.searching() && a.status.is_some());
    t.check(ok, "a failed search ends");
    let status = t.a().status.as_ref().map(|s| s.0.clone()).unwrap_or_default();
    t.check(status.contains("Can't reach Freesound"), format!("the failure is in the status bar: '{status}'"));
    t.app().status = None;

    // 4: results: the previews of the rows on screen load, the long one gets none.
    t.app().sfx.set_results(results());
    t.frames(3);
    let ok = t.until(10_000, |a| a.sfx.ready(1) && a.sfx.ready(2));
    t.check(ok, "the waveforms of the visible rows load");
    t.frames(2);
    let (r1, w1) = row(&t, 1);
    let (r2, w2) = row(&t, 2);
    t.check(!t.a().sfx.ready(3), "a 10 minute sound loads no preview");
    t.check(w1.height() > 10.0 && w1.width() > 150.0 && r1.bottom() <= r2.top() + 0.5, "each row has its waveform under the name");

    // 5: listening: a click on the wave plays from there, the line moves, another result takes over, the name stops it.
    t.click(w1.left() + w1.width() * 0.5, w1.center().y);
    let at = t.a().sfx.at(1);
    t.check(t.a().sfx.is_playing() == Some(1) && (0.45..0.7).contains(&at), format!("click on the wave plays from the middle (at {at:.2})"));
    t.forget_clicks();
    t.click(w1.left() + w1.width() * 0.1, w1.center().y);
    let at = t.a().sfx.at(1);
    t.check(t.a().sfx.is_playing() == Some(1) && at < 0.3, format!("click again jumps there (at {at:.2})"));
    t.forget_clicks();
    t.click(w2.left() + 20.0, w2.center().y);
    t.check(t.a().sfx.is_playing() == Some(2), "starting another result stops the previous one");
    t.forget_clicks();
    t.click(r2.left() + 30.0, r2.top() + 12.0);
    t.check(t.a().sfx.is_playing().is_none(), "a click on the name stops it");
    t.forget_clicks();
    t.click(r1.left() + 30.0, r1.top() + 12.0);
    let (at, playing) = (t.a().sfx.at(1), t.a().sfx.is_playing());
    t.check(playing == Some(1) && at < 0.3, "a click on the name plays from the start");
    t.forget_clicks();

    // 6: a double-click only listens: nothing is added.
    let before = fingerprint(t.project());
    let (r1, _) = row(&t, 1);
    t.click(r1.left() + 30.0, r1.top() + 12.0);
    t.click(r1.left() + 30.0, r1.top() + 12.0);
    t.settle();
    t.check(t.a().sfx.adding.is_none() && fingerprint(t.project()) == before, "a double-click adds nothing");
    t.check(!t.session().join("freesound-1.wav").exists() && !t.session().join(CREDITS).exists(), "and writes no file");
    t.forget_clicks();

    // 7: drag onto a track: the block lands at the drop position of that track.
    let (r2, _) = row(&t, 2);
    let d = t.doc();
    let p = d.ed.project();
    let fpp = d.wave.view.fpp;
    let x = d.wave.area.left() + tracks::HEADER_W + ((3.0 * p.sample_rate as f64 - d.wave.view.start) / fpp) as f32;
    let y = d.wave.lane_top(p, 0) + 40.0;
    t.drag(&[(r2.left() + 30.0, r2.top() + 12.0), (r2.left() + 90.0, r2.top() + 40.0), (x - 40.0, y), (x, y)]);
    let ok = t.until(10_000, |a| a.sfx.adding.is_none() && !a.busy());
    t.check(ok, "the dragged sound is added");
    let p = t.project();
    let at = p.tracks[1].blocks.iter().find(|b| b.source.info.name == "freesound-2").map(|b| b.offset);
    let want = 3 * p.sample_rate as u64;
    t.check(at.is_some_and(|o| o.abs_diff(want) as f64 <= 2.0 * fpp), format!("dropped at 3 s on a block of track 1: on a track right under it, block at {at:?}, wanted {want}"));
    t.check(t.session().join("freesound-2.wav").is_file(), "its file is in the song's folder");
    let credits = std::fs::read_to_string(t.session().join(CREDITS)).unwrap_or_default();
    t.check(credits.lines().count() == 1 && credits.contains("A very long name for a very short sound that must be cut with dots.wav - somebody - CC BY 4.0 - https://freesound.org/people/somebody/sounds/2/"), format!("credits.txt: {credits:?}"));
    t.act(Action::Undo);
    t.check(t.project().tracks[0].blocks.iter().all(|b| b.source.info.name != "freesound-2"), "one undo takes the dropped sound out");
    // 8: a sound never goes into an instrument track: it gets a track of its own.
    let mut p = t.project().clone();
    let audio = p.tracks[0].id;
    let note = crate::core::instrument::Note { start: 0, len: 4_000, key: 60, velocity: 100, bend: Default::default() };
    p.tracks.push(crate::core::model::Track::new("Keys", vec![crate::core::instrument::render::test_block(p.sample_rate, p.channels, 0, 8_000, vec![note], Default::default())]));
    let keys = p.tracks[1].id;
    t.app().apply(crate::core::edit::Edit { project: p, changes: vec![] });
    t.check(t.a().audio_track(Some(audio)) == Some(audio) && t.a().audio_track(Some(keys)).is_none() && t.a().audio_track(Some(u64::MAX)).is_none(), "an audio track takes the sound, a track of notes or a gone one does not");
    t.finish();
}

/// A blank song: dragging onto the song area makes the sound its first track.
#[test]
fn drive_sounds_in_a_blank_song() {
    let mut t = T::new(Setup { name: "sounds-blank", panel: true, ..Default::default() });
    t.app().settings.freesound_key = "test-key".into();
    t.app().sfx.set_results(results());
    t.check(t.a().doc.as_ref().is_some_and(|d| d.temp), "the song is blank");
    let ok = t.until(10_000, |a| a.sfx.ready(1));
    t.check(ok, "a preview loads");
    t.frames(2);
    let (r1, _) = row(&t, 1);
    let x = crate::gui::songs_panel::WIDTH + 200.0;
    t.drag(&[(r1.left() + 30.0, r1.top() + 12.0), (r1.left() + 90.0, r1.top() + 40.0), (x - 40.0, 300.0), (x, 300.0)]);
    let ok = t.until(10_000, |a| a.sfx.adding.is_none() && a.has_sound());
    t.check(ok, "the sound opens in the blank song");
    t.check(t.project().tracks.len() == 1 && t.project().tracks[0].blocks[0].source.info.name == "freesound-1", "its first track holds it");
    t.finish();
}

/// Typing searches 0.75 s after the last key, once; Enter at once; an emptied field clears the results.
#[test]
fn drive_sounds_search_as_you_type() {
    let mut t = T::new(Setup { name: "sounds-typing", panel: true, ..Default::default() });
    t.app().settings.freesound_key = "test-key".into();
    t.frames(2);
    t.ctrl(Key::F);
    t.frames(2);
    // 1: three letters 0.3 s apart (each under the pause), then silence: one search, after the last key.
    for letter in ["d", "o", "o"] {
        t.type_text(letter);
        t.wait(300);
        t.check(t.a().sfx.searches == 0, "no search while the typing goes on");
    }
    let ok = t.until(2000, |a| a.sfx.searches > 0);
    t.check(ok && t.a().sfx.searches == 1, format!("one search after the pause ({} started)", t.a().sfx.searches));
    t.wait(1000);
    t.check(t.a().sfx.searches == 1, "and no second one");
    // 2: Enter searches at once.
    t.type_text("r");
    t.tap(Key::Enter, Default::default());
    t.check(t.a().sfx.searches == 2, "Enter searches at once");
    t.wait(1000);
    t.check(t.a().sfx.searches == 2, "the pause after Enter fires nothing more");
    // 3: an emptied field starts no request and clears the results.
    t.app().sfx.set_results(results());
    t.ctrl(Key::F);
    t.frames(2);
    for _ in 0..4 {
        t.tap(Key::Backspace, Default::default());
    }
    t.wait(1000);
    t.check(t.a().sfx.searches == 2 && t.a().sfx.hit_count() == 0, "an empty field makes no request and clears the results");
    t.finish();
}

/// The wheel over the Library results scrolls them (the Songs list has its own area).
#[test]
fn drive_sounds_wheel_scrolls_results() {
    let mut t = T::new(Setup { name: "sounds-wheel", panel: true, ..Default::default() });
    t.app().settings.freesound_key = "test-key".into();
    t.app().sfx.set_results((1..=30).map(|i| hit(i, &format!("Sound {i}"), 600.0)).collect());
    t.frames(3);
    let (r1, _) = row(&t, 1);
    t.wheel(r1.center().x, r1.center().y, -5.0, Default::default());
    t.frames(3);
    let moved = t.a().sfx.rows.iter().find(|r| r.0 == 1).is_none_or(|r| r.1.top() < r1.top() - 20.0);
    t.check(moved, "the wheel scrolls the Library results");
    t.finish();
}

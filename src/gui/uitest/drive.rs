//! The old `--dev-drive*` checks as GUI tests: same steps, same assertions, same texts. The numbers
//! in the comments are the old drive's step numbers.

use super::{test_dir, tone_file, Setup, T};
use crate::core::{detect, edit, effects, model::Project, render::Chunks};
use crate::gui::{
    dropzone::Dropped,
    find,
    theme::{BLOCK_STRIP_H, RULER_H},
    tracks::HEADER_W,
    wave::{View, ADD_ROW, LR_H, TRACK_H},
    Action, Dialog, TaskKind,
};
use eframe::egui::{Key, Modifiers};
use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// CPU time this thread has used, in ms: unlike the clock on the wall, it does not count what other programs take.
fn thread_ms() -> u64 {
    use windows_sys::Win32::{Foundation::FILETIME, System::Threading::{GetCurrentThread, GetThreadTimes}};
    let mut t = [FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }; 4];
    let [created, exited, kernel, user] = &mut t;
    // SAFETY: four out values of the calling thread.
    assert!(unsafe { GetThreadTimes(GetCurrentThread(), created, exited, kernel, user) } != 0);
    let ms = |f: &FILETIME| (((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64) / 10_000;
    ms(kernel) + ms(user)
}

/// A fingerprint of every sample (exact: same samples in the same order give the same value).
pub(super) fn fingerprint(p: &Project) -> String {
    let mut chunks = Chunks::new(p, 0..p.len(), 1 << 16);
    let (mut a, mut b, mut i) = (0f64, 0f64, 0u64);
    while let Some(buf) = chunks.next_chunk() {
        for k in 0..buf[0].len() {
            for ch in buf {
                a += ch[k].abs() as f64;
                b += ch[k] as f64 * ((i % 997) as f64);
            }
            i += 1;
        }
    }
    format!("{a:.6}/{b:.6}")
}

fn open(name: &'static str) -> T {
    let file = tone_file(&test_dir(name), "take one.wav", 20.0, 44_100, false);
    T::new(Setup { name, file: Some(file), ..Default::default() })
}

/// Like `open`, but `MICUS_DRIVE_FILE` (outils/perf.ps1 points it at a 2 h file) replaces the generated 20 s tone.
fn open_sound(name: &'static str, pauses: bool) -> T {
    let file = std::env::var_os("MICUS_DRIVE_FILE").map(PathBuf::from).unwrap_or_else(|| {
        let (file, rate) = if pauses { ("pauses.wav", 48_000) } else { ("take one.wav", 44_100) };
        tone_file(&test_dir(name), file, 20.0, rate, pauses)
    });
    T::new(Setup { name, file: Some(file), ..Default::default() })
}

/// Select, cut, undo, paste, play, follow, loop, save, zoom (the old `--dev-drive <file>`).
#[test]
fn drive() {
    let mut t = open("drive");
    let (len0, name) = (t.len(), t.doc().name.clone());
    t.note(format!("ok   opened {name} ({len0} frames)"));
    // 2-4: C twice cuts the block in three; a click on the middle one selects it.
    t.click(300.0, 150.0);
    t.press(Key::C);
    t.click(600.0, 150.0);
    t.press(Key::C);
    t.click(450.0, 150.0);
    let cut = t.doc().wave.range().map_or(0, |s| s.end - s.start);
    t.check(cut > 0 && t.project().tracks[0].blocks.len() == 3, format!("two cuts and a click selected the middle block: {cut} frames"));
    t.ctrl(Key::X); // 5
    let len = t.len();
    t.check(len == len0 && t.project().tracks[0].blocks.len() == 2 && t.a().clip.is_some(), format!("Ctrl+X cut the middle block and left its place: {len0} -> {len} frames"));
    t.ctrl(Key::Z); // 6
    let len = t.len();
    t.check(len == len0, format!("Ctrl+Z undo: back to {len} frames"));
    t.ctrl(Key::V); // 7
    let len = t.len();
    let p = t.project();
    t.check(len == len0 && p.tracks.len() == 2 && p.tracks[0].blocks.len() == 3 && p.tracks[1].len() == p.tracks[1].blocks[0].offset + cut, format!("Ctrl+V on a block: on a new track, nothing pushed ({len} frames)"));
    // 8-9: Space plays (the silent clock keeps time like a sound card), a device change rebuilds it.
    let from = t.doc().wave.playhead;
    let pressed = Instant::now();
    t.press(Key::Space);
    t.until(3000, |a| a.player.pos() != from);
    let (pos, waited) = (t.pos(), pressed.elapsed());
    t.check(t.playing() && pos > from, format!("Space plays: sound moved after {} ms", waited.as_millis()));
    t.app().player.simulate_device_change(); // the stream is rebuilt, playback goes on
    t.until(3000, |a| a.player.is_playing() && a.player.pos() > pos); // the rebuild runs on its own thread
    t.check(t.playing() && t.pos() > pos, "playback went on after an output device change"); // 81
    // 90-96: Follow: a wheel scroll during playback stops it; a click in the ruler (seek) resumes it.
    let rate = t.project().sample_rate as u64;
    {
        let doc = t.app().doc.as_mut().unwrap();
        // A 0.2 s window, so the playhead leaves it fast.
        let vis = doc.wave.visible_frames();
        doc.wave.view.fpp *= 0.2 * rate as f64 / vis;
        doc.wave.view.start = 0.0;
        doc.wave.free = false;
    }
    t.until(3000, |a| a.player.is_playing() && a.doc.as_ref().is_some_and(|d| d.wave.view.start > 0.0));
    let start = t.doc().wave.view.start;
    t.check(t.playing() && start > 0.0, format!("playback pages the view forward (start {start:.0})")); // 91
    // Wheel up scrolls back in time, away from the playhead: scrolling forward could meet it again, depending on its phase in the 0.2 s page.
    t.wheel(400.0, 150.0, 1.0, Modifiers::SHIFT);
    t.frame();
    let scrolled = t.doc().wave.view.start; // where the user scrolled to
    t.wait(700);
    let kept = t.doc().wave.view.start;
    t.check(t.playing() && kept == scrolled, format!("after a wheel scroll the view stays put during playback ({kept:.0} / {scrolled:.0})")); // 93
    let (rx, ry) = (t.doc().wave.area.left() + HEADER_W + 200.0, t.doc().wave.area.top() + RULER_H / 2.0);
    t.pointer(rx, ry, Some(true));
    t.pointer(rx, ry, Some(false));
    t.wait(700);
    let after = t.doc().wave.view.start;
    t.check(t.playing() && after != scrolled, format!("a seek in the ruler makes the view follow again ({after:.0})")); // 96
    // 100-105: Loop while playing: each change reaches the engine at once, no pause/resume.
    let pos = t.pos();
    let end = pos + rate; // 1 s: a stalled CI machine must not play past it before the loop is set
    t.app().doc.as_mut().unwrap().wave.zone = Some(pos..end);
    t.app().queue.push(Action::Loop);
    t.wait(1300);
    let pos = t.pos();
    t.check(t.playing() && pos <= end, format!("loop turned on while playing wraps at the selection end ({pos} <= {end})"));
    let end = pos + rate;
    t.app().doc.as_mut().unwrap().wave.zone = Some(pos..end);
    t.wait(1300);
    let pos = t.pos();
    t.check(t.playing() && pos <= end, format!("a new selection while looping becomes the loop ({pos} <= {end})"));
    t.app().doc.as_mut().unwrap().wave.zone = None; // the loop is the whole sound
    t.until(3000, |a| a.player.pos() > end);
    let pos = t.pos();
    t.check(t.playing() && pos > end, format!("clearing the selection while looping plays on past its end ({pos} > {end})"));
    t.app().queue.push(Action::Loop); // off
    t.wait(300);
    t.check(t.a().player.bounds().1.is_none(), "loop turned off while playing reaches the engine");
    // Loop on with the playhead already past the selection end: the whole sound loops.
    let pos = t.pos();
    t.check(pos > rate / 10, format!("(the playhead is past 0.1 s: {pos})"));
    t.app().doc.as_mut().unwrap().wave.zone = Some(0..rate / 10);
    t.app().queue.push(Action::Loop);
    t.wait(300);
    let len = t.len();
    t.check(t.playing() && t.a().player.bounds() == (len, Some(0..len)), "loop on past the selection end loops the whole sound");
    t.app().doc.as_mut().unwrap().wave.zone = None;
    t.app().queue.push(Action::Loop); // leave it off
    t.press(Key::Space);
    // 10: Space pauses; a fresh name each run, so the save does not stop on REPLACE.
    t.check(!t.playing(), "Space pauses");
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_secs());
    let dir = t.dir.clone();
    {
        let doc = t.app().doc.as_mut().unwrap();
        doc.export.name = format!("{}_drive_{stamp}", doc.export.name);
        doc.export.folder = dir;
    }
    t.ctrl(Key::S);
    // 11
    let doc = t.doc();
    let target = doc.export.folder.join(format!("{}.{}", doc.export.name, doc.export.format));
    let saved = t.a().status.as_ref().is_some_and(|(s, _)| s.starts_with("Saved to"));
    t.check(saved && target.is_file(), format!("Ctrl+S saved {}", target.display()));
    let _ = std::fs::remove_file(&target); // one 3.5 MB file per run otherwise
    let fpp = t.doc().wave.view.fpp;
    t.wheel(400.0, 150.0, 1.0, Modifiers::CTRL);
    // 12: autosave runs 1 s after a change.
    let index = t.session().join("index.toml");
    t.until(4000, |_| index.is_file());
    let now = t.doc().wave.view.fpp;
    t.check(now != fpp, format!("Ctrl+wheel zooms: {fpp:.0} -> {now:.0} frames per pixel"));
    t.check(index.is_file(), "the session index was written while editing");
    t.finish();
}

/// Edit, save, close with a Save running; then relaunch (the old `--dev-drive-session <file>` and
/// `--dev-drive-session`).
#[test]
fn drive_session() {
    let started = Instant::now();
    let mut t = open_sound("session", false);
    t.note(format!("ok   opened {} in {} ms", t.doc().name, started.elapsed().as_millis()));
    let (len0, rate) = (t.len(), t.project().sample_rate as u64);
    let dir = t.dir.clone();
    t.app().doc.as_mut().unwrap().export.folder = dir;
    t.app().doc.as_mut().unwrap().wave.select(rate..rate * 2);
    t.ctrl(Key::X);
    let len = t.len();
    t.check(len == len0 && t.project().tracks[0].blocks.len() == 2, format!("cut 1 s, its place stays: {len} frames"));
    let cut_state = (len, fingerprint(t.project()));
    let started = Instant::now();
    t.act(Action::SelectAll);
    t.app().run_effect(effects::find("normalize").unwrap(), vec![-3.0]);
    t.settle();
    t.note(format!("ok   Normalize took {} ms", started.elapsed().as_millis()));
    t.app().doc.as_mut().unwrap().wave.select(0..rate / 2);
    t.ctrl(Key::X);
    for (format, ext) in [("wav", ".wav"), ("flac", ".flac")] {
        let doc = t.app().doc.as_mut().unwrap();
        doc.wave.sel.clear();
        doc.export.name = "drive export".into();
        doc.export.format = format;
        doc.export.picked = true;
        let target = doc.export.folder.join(format!("drive export.{format}"));
        doc.export.confirmed.insert(target);
        let started = Instant::now();
        t.ctrl(Key::S);
        let saved = t.a().status.as_ref().is_some_and(|(s, _)| s.starts_with("Saved to") && s.ends_with(ext));
        t.check(saved, format!("Ctrl+S saved {} in {} ms", format.to_uppercase(), started.elapsed().as_millis()));
    }
    let doc = t.app().doc.as_mut().unwrap();
    doc.wave.zone = Some(rate..rate * 3);
    doc.wave.playhead = rate;
    doc.export.name = "drive session é".into();
    t.wheel(400.0, 150.0, 1.0, Modifiers::CTRL);
    t.frames(2);
    let (len, fpp) = (t.len(), t.doc().wave.view.fpp);
    let final_state = (len, fpp.to_string(), fingerprint(t.project()));
    t.note("ok   3 undo steps, closing");
    // A Save that holds still until cancelled: Close must ask "Stop saving?" instead of closing.
    let never = t.dir.join("never written.wav");
    let doc = t.app().doc.as_mut().unwrap();
    let _ = doc.ed.run("Saving", |_, ctl| {
        while !ctl.is_cancelled() {
            std::thread::sleep(Duration::from_millis(10));
        }
        Err(crate::core::Error::Cancelled)
    });
    doc.task = Some((TaskKind::Save { target: never }, Instant::now()));
    let closing = Instant::now();
    t.close();
    let asked = matches!(t.a().dialog, Some(Dialog::StopSaving)) && t.doc().ed.task_status().is_some();
    t.check(asked, "Close during a Save asks \"Stop saving?\" and the Save keeps running");
    t.app().stop_and_close(); // what the Stop button does
    // The app waits for it a second at most, then leaves: on a loaded machine the end of the job can come after that.
    let ended = t.until(1000, |a| a.doc.as_ref().is_some_and(|d| d.ed.task_status().is_none()));
    t.check(ended, "Stop cancelled the Save");
    t.close(); // the window then closes: the session is written
    t.note(format!("ok   Close, Stop and the session write took {} ms", closing.elapsed().as_millis()));
    let log = t.log.take();
    drop(t);

    // The relaunch: the session is back as it was; undo restores the exact audio.
    let started = Instant::now();
    let mut t = T::new(Setup { name: "session", restore: true, ..Default::default() });
    t.log.replace(log);
    t.note(format!("ok   restored and loaded in {} ms", started.elapsed().as_millis()));
    let (len, doc) = (t.len(), t.doc());
    let sel = doc.wave.zone.clone().map_or(String::new(), |s| format!("{} {}", s.start, s.end));
    let v = doc.wave.view;
    let same = len == final_state.0 && sel == format!("{} {}", rate, rate * 3) && v.fpp.to_string() == final_state.1 && fingerprint(t.project()) == final_state.2;
    t.check(same, format!("audio, loop zone {sel} and zoom {:.1} came back", v.fpp));
    let doc = t.doc();
    t.check(doc.export.name == "drive session é" && doc.wave.playhead == rate, format!("export name '{}' and playhead came back", doc.export.name));
    t.ctrl(Key::Z);
    t.ctrl(Key::Z); // undo the second cut, then the Normalize
    let len = t.len();
    t.check(len == cut_state.0 && fingerprint(t.project()) == cut_state.1, format!("two undos after relaunch: exact samples before Normalize ({len} frames)"));
    t.ctrl(Key::Z);
    let len = t.len();
    t.check(len == len0, format!("third undo: original length {len}"));
    t.finish();
}

/// Find silences from the Edit menu action, toggle a region off and on by clicking it, Delete
/// removes them all in one step, Ctrl+Z brings back the exact audio (the old `--dev-drive-find`).
#[test]
fn drive_find() {
    let mut t = open_sound("find", true);
    let (len0, name) = (t.len(), t.doc().name.clone());
    t.note(format!("ok   opened {name} ({len0} frames)"));
    let before = fingerprint(t.project());
    t.act(Action::SelectAll);
    t.act(Action::FindSilences); // Effects > Find silences
    t.until(5000, |a| a.doc.as_ref().and_then(|d| d.find.as_ref()).is_some_and(|f| !f.regions.is_empty()));
    let doc = t.doc();
    let f = doc.find.as_ref();
    let n = f.map_or(0, |f| f.regions.len());
    // The same detection again, timed (it runs on the UI thread).
    let started = Instant::now();
    let mut again = find::Find::new(find::Kind::Silences, doc.ed.project(), vec![(0, 0..len0)]);
    again.update(&t.a().settings, doc.ed.project().sample_rate);
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    t.check(f.is_some_and(|f| f.kind == find::Kind::Silences && f.on.iter().all(|o| *o)) && n > 0, format!("Find silences found {n} regions, all selected ({ms:.1} ms on the UI thread)"));
    // The Find clicks pass too (it runs on a worker thread in the app).
    let started = Instant::now();
    let clicks = detect::find_clicks(t.project(), 0, 0..len0, &Default::default()).map_or(0, |c| c.len());
    t.note(format!("info Find clicks pass: {clicks} candidates in {:.1} s", started.elapsed().as_secs_f64()));
    // Screen x of the middle of the first region (the time axis starts right of the headers).
    let doc = t.doc();
    let first = &doc.find.as_ref().unwrap().regions[0].1;
    let x = doc.wave.area.left() + HEADER_W + ((((first.start + first.end) / 2) as f64 - doc.wave.view.start) / doc.wave.view.fpp) as f32;
    let on = |t: &T| t.doc().find.as_ref().and_then(|f| f.on.first().copied());
    t.click(x, 150.0);
    t.check(on(&t) == Some(false), "a click on a region unselects it");
    t.click(x, 150.0);
    t.check(on(&t) == Some(true), "a second click selects it again");
    let doc = t.doc();
    let f = doc.find.as_ref().unwrap();
    let s = &t.a().settings.silence;
    let keep = if s.keep_pause { (s.pause_secs * doc.ed.project().sample_rate as f32) as u64 } else { 0 };
    let cut = len0 - detect::cut_silences(doc.ed.project(), 0, &f.selected()[0].1, keep).project.len();
    let started = Instant::now();
    t.press(Key::Delete);
    let len = t.len();
    t.check(t.doc().find.is_none() && cut > 0 && len == len0 - cut, format!("Delete removed {cut} frames in one go and left the mode: {len0} -> {len} ({} ms)", started.elapsed().as_millis()));
    t.ctrl(Key::Z);
    let len = t.len();
    t.check(len == len0 && fingerprint(t.project()) == before, format!("one Ctrl+Z brought back the exact audio: {len} frames"));
    t.finish();
}

/// Batch window on a folder: tick Normalize, Run to the end (no frame over 250 ms), check every
/// file's state and output; Close, reopen, Run and Cancel at once: the rest is cancelled (the old
/// `--dev-drive-batch`, on a mixed folder with a space and an accent in its path).
#[test]
fn drive_batch() {
    use crate::core::batch::FileState;
    let dir = test_dir("batch");
    let (input, out) = (dir.join("lot é in"), dir.join("lot é out"));
    let _ = std::fs::remove_dir_all(&input);
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&input).unwrap();
    tone_file(&input, "take 1.wav", 20.0, 44_100, false);
    for (name, secs) in [("voix é.mp3", 15.0), ("loop.flac", 12.0)] {
        let p = Project::from_source(super::fixtures::tone(name, secs, &[]));
        let path = input.join(name);
        let enc = crate::core::encode::for_path(&path).unwrap();
        crate::core::encode::export(&p, 0..p.len(), enc, &crate::core::export::encode_opts(&p), &path, &Default::default()).unwrap();
    }
    std::fs::write(input.join("broken.mp3"), "not a sound").unwrap();
    let mut t = T::new(Setup { name: "batch", ..Default::default() });
    t.app().settings.batch.folder = Some(out.clone());
    t.act(Action::Batch(vec![input.clone()]));
    t.wait(400); // the window centres itself first
    t.check(t.a().batch.is_some(), "the batch window opens");
    t.click(782.0, 479.0); // Normalize tick (one step row lower since Voice style joined the list)
    let steps = t.a().settings.batch.steps.clone();
    t.check(steps == ["normalize"], format!("Normalize ticked: steps {steps:?}"));
    // 5: Run, and no frame may freeze while the files are processed.
    let running = |t: &T| t.a().batch.as_ref().is_some_and(|w| w.running());
    t.click(1082.0, 681.0);
    // The run stays where it is: a frame that waited for it would last until the hold gives up.
    let hold = |t: &T, on: bool| t.a().batch.as_ref().is_some_and(|w| w.hold(if on { 0.0 } else { f32::INFINITY }));
    hold(&t, true);
    t.frames(10);
    t.check(hold(&t, false), "frames are drawn while the run stands still");
    let mut longest = 0;
    let done = |t: &T| !running(t) && t.a().batch.as_ref().and_then(|w| w.states()).is_some_and(|s| !s.is_empty());
    for _ in 0..12_000 {
        let started = thread_ms();
        t.frame();
        longest = longest.max(thread_ms() - started);
        if done(&t) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let states = t.a().batch.as_ref().and_then(|w| w.states()).unwrap_or_default();
    let done: Vec<_> = states.iter().filter_map(|s| if let FileState::Done(p) = s { Some(p.clone()) } else { None }).collect();
    let failed = states.iter().filter(|s| matches!(s, FileState::Failed(_))).count();
    let outs_ok = done.iter().all(|p| p.is_file() && p.starts_with(&out));
    t.note(format!("     states {states:?}"));
    t.check(done.len() + 1 == states.len() && failed == 1 && outs_ok, format!("run: {} done (outputs in the folder {outs_ok}), {failed} failed", done.len()));
    // The work of the frame itself, whatever else runs on the machine.
    t.check(longest < 500, format!("no frame froze during the run (longest frame {longest} ms of work)"));
    // 7-13: Close, reopen on the same folder, Run, and Cancel at once.
    t.click(1076.0, 681.0); // Close
    t.act(Action::Batch(vec![input]));
    t.wait(400);
    t.check(t.a().batch.is_some(), "the batch window opens");
    t.click(1082.0, 681.0); // Run
    hold(&t, true);
    t.check(running(&t), "the second run is still going when Cancel is pressed");
    t.click(1072.0, 681.0); // Cancel
    t.until(120_000, |a| a.batch.as_ref().is_some_and(|w| !w.running()));
    let states = t.a().batch.as_ref().and_then(|w| w.states()).unwrap_or_default();
    let skipped = states.iter().filter(|s| matches!(s, FileState::Skipped)).count();
    t.note(format!("     states {states:?}"));
    t.check(skipped > 0 && !states.contains(&FileState::Waiting), format!("Cancel stops the run: {skipped} cancelled"));
    t.finish();
}

/// Multitrack: tracks are added, set, edited, moved and deleted by clicks and keys, then every step
/// is undone and the first track's audio is exactly back (the old `--dev-drive-multitrack`).
#[test]
fn drive_multitrack() {
    let mut t = open("multitrack");
    let (len0, name) = (t.len(), t.doc().name.clone());
    let path = t.project().tracks[0].blocks.first().and_then(|b| b.source.info.path.clone()).expect("the opened file has a path");
    let mut expect = vec![fingerprint(t.project())];
    t.note(format!("ok   opened {name} ({len0} frames)"));
    let dir = t.dir.clone();
    // Geometry, read fresh each time (the layout moves as tracks come and go).
    let area = |t: &T| t.doc().wave.area;
    let lane = |t: &T, i: usize| t.doc().wave.lane_top(t.project(), i);
    let x0 = |t: &T| area(t).left() + HEADER_W;
    let frame_at = |t: &T, x: f32| (t.doc().wave.view.start + (x - x0(t)) as f64 * t.doc().wave.view.fpp) as u64;
    let x_of = |t: &T, f: u64| x0(t) + ((f as f64 - t.doc().wave.view.start) / t.doc().wave.view.fpp) as f32;
    let near = |t: &T, a: u64, b: u64| a.abs_diff(b) as f64 <= t.doc().wave.view.fpp + 1.0;
    let n = |t: &T| t.project().tracks.len();
    let sel_t = |t: &T| t.doc().wave.track_index(t.project());
    let hover = |t: &mut T, x: f32, y: f32| {
        t.h.input_mut().hovered_files.push(eframe::egui::HoveredFile { path: Some(path.clone()), ..Default::default() });
        t.pointer(x, y, None);
    };
    let add_track = |t: &mut T| {
        let (x, y) = (area(t).left() + 88.0, lane(t, n(t)) + ADD_ROW / 2.0);
        t.click(x, y); // "+ Track"
    };
    // 2-4: two files at the playhead, "+ Track".
    t.app().doc.as_mut().unwrap().wave.playhead = len0 / 2;
    t.app().insert_file(path.clone(), None);
    t.settle();
    let p = t.project();
    let ok = n(&t) == 2 && p.tracks[1].blocks[0].offset == len0 / 2 && t.len() == len0 / 2 + len0 && sel_t(&t) == 1;
    t.check(ok, format!("a file added at the playhead went into a new selected track '{}' at {}", p.tracks[1].name, p.tracks[1].blocks.first().map_or(0, |b| b.offset)));
    t.app().doc.as_mut().unwrap().wave.playhead = 0;
    t.app().insert_file(path.clone(), None);
    t.settle();
    t.check(n(&t) == 3 && sel_t(&t) == 2 && t.project().tracks[2].blocks[0].offset == 0, "a second file at 0:00 made track 3");
    add_track(&mut t);
    t.settle();
    t.check(n(&t) == 4 && t.project().tracks[3].blocks.is_empty() && sel_t(&t) == 3, format!("+ Track added an empty selected track '{}'", t.project().tracks[3].name));
    // 6-10: M of track 1, S of track 2.
    let (ax, l0, l1) = (area(&t).left(), lane(&t, 0), lane(&t, 1));
    t.click(ax + HEADER_W - 37.0, l0 + 15.0);
    let p = t.project();
    t.check(p.tracks[0].mute && !p.audible(0), "M mutes track 1");
    t.click(ax + HEADER_W - 19.0, l1 + 15.0);
    let p = t.project();
    t.check(p.tracks[1].solo && (0..4).filter(|i| p.audible(*i)).eq([1]), "S solos track 2: only it is heard");
    // 10-13: C twice in track 3, a click on its middle block selects it; Ctrl+X cuts there only.
    let l2 = lane(&t, 2);
    for dx in [100.0, 300.0] {
        t.click(ax + HEADER_W + dx, l2 + 60.0);
        t.press(Key::C);
    }
    t.click(ax + HEADER_W + 200.0, l2 + 60.0);
    let cut = t.doc().wave.range().map_or(0, |s| s.end - s.start);
    t.check(sel_t(&t) == 2 && cut > 0 && t.project().tracks[2].blocks.len() == 3, format!("two cuts in track 3 and a click selected its middle block: {cut} frames"));
    let lens: Vec<(u64, u64)> = t.project().tracks.iter().map(|t| (t.id, t.len())).collect();
    t.ctrl(Key::X);
    let ok = t.project().tracks.iter().zip(&lens).all(|(tr, (_, l))| tr.len() == *l);
    t.check(ok && t.project().tracks[2].blocks.len() == 2, "Ctrl+X cut from track 3 only, nothing moved");
    expect.push(fingerprint(t.project()));
    let click2 = |t: &mut T, x: f32, y: f32, last_off: f32| {
        for (i, pressed) in [true, false, true, false].into_iter().enumerate() {
            t.pointer(x + if i == 3 { last_off } else { 0.0 }, y, Some(pressed));
        }
        t.settle();
    };
    // A double-click on the gap, then Delete: it closes on track 3 only.
    click2(&mut t, ax + HEADER_W + 200.0, l2 + 60.0, 0.0);
    t.press(Key::Delete);
    let ok = t.project().tracks.iter().zip(&lens).enumerate().all(|(i, (tr, (_, l)))| tr.len() == if i == 2 { l - cut } else { *l });
    t.check(ok, "Delete on the gap closed it on track 3 only");
    expect.push(fingerprint(t.project()));
    t.forget_clicks();
    t.app().doc.as_mut().unwrap().wave.playhead = t.project().tracks[2].blocks[0].end();
    // 14-15: Fade in with everything selected runs on every track; with nothing selected, on none.
    let lens: Vec<(u64, u64)> = t.project().tracks.iter().map(|t| (t.id, t.len())).collect();
    let fade = effects::find("fade-in").unwrap();
    t.app().doc.as_mut().unwrap().wave.sel.clear();
    t.app().run_effect(fade, vec![]);
    t.check(expect.last() == Some(&fingerprint(t.project())), "no selection: nothing changes");
    t.act(Action::SelectAll);
    let started = Instant::now();
    t.app().run_effect(fade, fade.params().iter().map(|p| p.default).collect());
    t.settle();
    let same_lens = t.project().tracks.iter().map(|t| (t.id, t.len())).eq(lens.iter().copied());
    let changed = expect.last() != Some(&fingerprint(t.project()));
    t.app().doc.as_mut().unwrap().wave.sel.clear();
    t.check(same_lens && changed, format!("Fade in with all selected ran on every track in {} ms", started.elapsed().as_millis()));
    // Mono is an effect like the others: track 3 keeps its two pieces, on it or off it.
    let _ = t.app().doc.as_mut().unwrap().ed.set_fx(&[(2, 0), (2, 1)], |f| f.chain.set("mono", vec![]));
    t.settle();
    t.check(t.project().tracks[2].blocks.len() == 2 && t.project().tracks[2].blocks.iter().all(|b| b.source.data[0] == b.source.data[1]), "Convert to mono on track 3 alone kept its pieces and their fades");
    t.ctrl(Key::Z);
    t.settle();
    // The steps below want one piece: written as the batch window does.
    let len3 = t.project().tracks[2].len();
    let one = effects::apply(t.project().clone(), 2, effects::find("mono").unwrap(), &[], 0..len3, &Default::default()).unwrap();
    t.app().doc.as_mut().unwrap().ed.apply(one).unwrap();
    t.settle();
    // 15-18: track 4's header dragged to the top.
    let moved = t.project().tracks[3].id;
    let (l0, l3) = (lane(&t, 0), lane(&t, 3));
    t.pointer(ax + 60.0, l3 + 90.0, Some(true));
    t.pointer(ax + 60.0, l0 + 30.0, None);
    t.pointer(ax + 60.0, l0 + 5.0, Some(false));
    t.settle();
    t.check(t.project().tracks[0].id == moved && n(&t) == 4 && t.doc().wave.track == moved, "dragging track 4's header to the top moved it there");
    t.press(Key::Delete);
    t.check(n(&t) == 3 && t.project().track_index(moved).is_none(), "Delete with no selected block deleted the selected track");
    // 20-25: scrub in the ruler while playing.
    t.press(Key::Space);
    t.until(3000, |a| a.player.is_playing());
    let ry = area(&t).top() + RULER_H / 2.0;
    let x = x0(&t);
    t.pointer(x + 200.0, ry, Some(true));
    t.pointer(x + 400.0, ry, None);
    t.pointer(x + 600.0, ry, None);
    t.pointer(x + 600.0, ry, Some(false));
    t.wait(200);
    let zone = t.doc().wave.zone.clone();
    let ok = zone.as_ref().is_some_and(|s| near(&t, s.start, frame_at(&t, x + 200.0)) && near(&t, s.end, frame_at(&t, x + 600.0)));
    t.check(ok && t.doc().wave.sel.is_empty() && t.playing(), format!("dragging in the ruler sets the loop zone and playback goes on ({zone:?})"));
    t.app().doc.as_mut().unwrap().wave.zone = None;
    t.press(Key::Space);
    t.check(!t.playing(), "Space pauses");
    // 26-: "+ Track" again, then a block dragged by its strip into it.
    add_track(&mut t);
    t.settle();
    t.check(n(&t) == 4 && t.project().tracks[3].blocks.is_empty(), "+ Track added an empty track 4");
    let lens: Vec<(u64, u64)> = t.project().tracks.iter().map(|t| (t.id, t.len())).collect();
    let (x, l2, l3) = (x0(&t), lane(&t, 2), lane(&t, 3));
    t.pointer(x + 30.0, l2 + BLOCK_STRIP_H / 2.0, Some(true)); // track 3's block strip
    t.pointer(x + 130.0, l3 + 40.0, None);
    t.pointer(x + 130.0, l3 + 41.0, None);
    t.pointer(x + 130.0, l3 + 41.0, Some(false));
    t.settle();
    let p = t.project();
    let b = p.tracks[3].blocks.first();
    let ok = p.tracks[2].blocks.is_empty() && p.tracks[3].blocks.len() == 1 && b.is_some_and(|b| near(&t, b.offset, frame_at(&t, x + 100.0)) && b.len == lens[2].1);
    t.check(ok, format!("track 3's block dragged by its strip into track 4 at {}", b.map_or(0, |b| b.offset)));
    let moved_at = b.map_or(0, |b| b.offset);
    // 33-35: dropped over a full track it lands on a new one right under it (one Ctrl+Z puts everything back).
    let before = fingerprint(&crate::core::model::Project { tracks: vec![t.project().tracks[0].clone()], ..t.project().clone() });
    let (l0, l3) = (lane(&t, 0), lane(&t, 3));
    t.pointer(x + 130.0, l3 + BLOCK_STRIP_H / 2.0, Some(true));
    t.pointer(x + 130.0, l0 + 40.0, None);
    t.pointer(x + 130.0, l0 + 40.0, Some(false));
    t.settle();
    let p = t.project();
    let landed = n(&t) == 5 && p.tracks[1].blocks.iter().any(|b| b.offset == moved_at && b.len == lens[2].1);
    let full = fingerprint(&crate::core::model::Project { tracks: vec![p.tracks[0].clone()], ..p.clone() });
    t.check(before == full && landed && p.tracks[4].blocks.is_empty(), "a block dropped over a full track lands on a new one under it");
    t.ctrl(Key::Z);
    t.check(t.project().tracks[0].blocks.len() == 1 && t.project().tracks[3].blocks.first().is_some_and(|b| b.offset == moved_at), "one Ctrl+Z restored both tracks");
    // 35-38: a file held over track 2 before its block, then dropped.
    let l1 = lane(&t, 1);
    hover(&mut t, x + 50.0, l1 + 50.0);
    let from = t.doc().wave.playhead;
    hover(&mut t, x + 50.0, l1 + 50.0);
    t.h.input_mut().hovered_files.clear(); // the hover lasts until the app is told it ended
    t.h.input_mut().dropped_files.push(Arc::new(Dropped(path.clone())));
    t.frame();
    t.settle();
    let p = t.project();
    let ok = n(&t) == 5 && p.tracks[1].blocks.len() == 1 && p.tracks[2].blocks.iter().any(|b| b.offset == from) && sel_t(&t) == 2;
    t.check(ok, format!("a file dropped onto track 2's block went on a new track under it at {from}, now the selected one"));
    t.ctrl(Key::Z);
    // 38-41: a file dropped below the tracks makes a new track.
    let below = lane(&t, n(&t)) + ADD_ROW / 2.0;
    hover(&mut t, x + 300.0, below);
    let from = t.doc().wave.playhead;
    hover(&mut t, x + 300.0, below);
    t.h.input_mut().hovered_files.clear(); // the hover lasts until the app is told it ended
    t.h.input_mut().dropped_files.push(Arc::new(Dropped(path.clone())));
    t.frame();
    t.settle();
    let p = t.project();
    t.check(n(&t) == 5 && p.tracks[4].blocks.len() == 1 && p.tracks[4].blocks[0].offset == from, format!("a file dropped below the tracks made track 5 at {from}"));
    // 41-46: track 1's height grip dragged until L/R lanes show.
    let grip_y = area(&t).top() + RULER_H + TRACK_H; // the bottom of track 1 before it is resized
    t.pointer(ax + 60.0, grip_y - 4.0, None);
    t.pointer(ax + 60.0, grip_y - 4.0, Some(true));
    t.pointer(ax + 60.0, grip_y + 40.0, None);
    t.pointer(ax + 60.0, grip_y + 90.0, None);
    t.pointer(ax + 60.0, grip_y + 90.0, Some(false));
    t.settle();
    let (id, h) = (t.project().tracks[0].id, t.doc().wave.height(t.project().tracks[0].id));
    let kept = t.doc().ui_state().track_heights.contains(&(id, h));
    let stereo = t.project().tracks[0].blocks.first().is_some_and(|b| b.source.data.len() == 2);
    t.check(stereo && h >= LR_H && (h - TRACK_H - 94.0).abs() < 1.0 && kept && n(&t) == 5, format!("the grip made stereo track 1 {h} px tall (L/R lanes), kept in the session"));
    // 46-53: SAVE onto an existing file.
    for (name, bytes) in [("replace me.wav", Some(b"x")), ("replace other.wav", Some(b"x")), ("replace other_1.wav", None)] {
        let _ = match bytes {
            Some(b) => std::fs::write(dir.join(name), b),
            None => std::fs::remove_file(dir.join(name)),
        };
    }
    let doc = t.app().doc.as_mut().unwrap();
    doc.export.folder = dir.clone();
    doc.export.name = "replace me".into();
    doc.export.format = "wav";
    t.ctrl(Key::S);
    let target = t.doc().export.target();
    let size = std::fs::metadata(&target).map_or(0, |m| m.len());
    t.check(t.doc().export.armed.as_ref() == Some(&target) && size == 1 && t.a().dialog.is_none(), "SAVE onto an existing file turns into REPLACE, no dialog");
    t.press(Key::Escape);
    t.check(t.doc().export.armed.is_none(), "Esc cancels REPLACE");
    t.ctrl(Key::S);
    t.ctrl(Key::S);
    let size = std::fs::metadata(t.doc().export.target()).map_or(0, |m| m.len());
    t.check(size > 1 && t.doc().export.armed.is_none(), format!("a second click on REPLACE overwrote it ({size} bytes)"));
    t.app().doc.as_mut().unwrap().export.name = "replace other".into();
    t.ctrl(Key::S);
    t.check(t.doc().export.armed.is_some(), "REPLACE again on another existing file");
    t.click(1140.0, 705.0); // "Save as _1"
    t.settle();
    let size = |t: &T, n: &str| std::fs::metadata(t.doc().export.folder.join(n)).map_or(0, |m| m.len());
    let ok = t.doc().export.name == "replace other_1" && size(&t, "replace other.wav") == 1 && size(&t, "replace other_1.wav") > 1;
    t.check(ok, "Save as _1 saved replace other_1.wav and left the old file");
    for name in ["replace me.wav", "replace other.wav", "replace other_1.wav"] {
        let _ = std::fs::remove_file(dir.join(name));
    }
    // 100-110: double-click in track 5 (one block at `from`): the gap before it, then the block.
    let from = t.project().tracks[4].blocks[0].offset;
    t.forget_clicks(); // the REPLACE click above would make this a triple click
    let (x, l4) = (x0(&t), lane(&t, 4));
    let gap = x + (x_of(&t, from) - x) / 2.0;
    click2(&mut t, gap, l4 + 60.0, 0.0);
    let ok = sel_t(&t) == 4 && t.doc().wave.range() == Some(0..from);
    t.check(ok, format!("a double-click on the gap before track 5's block selected 0..{from} ({:?})", t.doc().wave.sel));
    // A third quick click keeps the selection (it was cleared, and Delete then removed the track).
    for pressed in [true, false, true, false, true, false] {
        t.pointer(gap, l4 + 60.0, Some(pressed));
    }
    t.settle();
    t.check(t.doc().wave.range() == Some(0..from), format!("a triple-click on the gap selects it too ({:?})", t.doc().wave.sel));
    t.press(Key::Delete);
    let b = t.project().tracks[4].blocks.first();
    t.check(b.is_some_and(|b| b.offset == 0 && t.project().tracks[1].blocks.len() == 1), "Delete on the gap moved track 5's block to 0, other tracks untouched");
    t.ctrl(Key::Z);
    t.forget_clicks(); // so the next clicks don't count as a triple click
    let on_block = x_of(&t, from) + 100.0;
    click2(&mut t, on_block, l4 + 60.0, 2.0); // the last release is 2 px off, like a real hand
    t.wait(600); // idle frames: the selection must outlive the release
    let p = t.project();
    let (b, len5) = (p.tracks[4].blocks.first(), p.tracks[4].len());
    let ok = b.is_some_and(|b| t.doc().wave.range() == Some(b.offset..b.end()) && b.offset == from && b.end() == len5);
    t.check(ok, format!("one Ctrl+Z put the block back and a double-click on it selected it only ({:?})", t.doc().wave.sel));
    // 111-116: a plain drag on a block moves it (it selects it too).
    let b0 = &t.project().tracks[4].blocks[0];
    t.check(t.doc().wave.range() == Some(b0.offset..b0.end()), format!("the double-click selection is still there after the release ({:?})", t.doc().wave.sel));
    let body = |t: &mut T, dx: f32, press: Option<bool>| {
        let (x, y) = (x_of(t, from) + 100.0 + dx, lane(t, 4) + 60.0);
        t.pointer(x, y, press);
    };
    body(&mut t, 0.0, Some(true));
    body(&mut t, 100.0, None);
    body(&mut t, 200.0, None);
    body(&mut t, 200.0, Some(false));
    t.settle();
    let b = t.project().tracks[4].blocks.first();
    let ok = n(&t) == 5 && b.is_some_and(|b| b.offset > from + 1000 && t.doc().wave.range() == Some(b.offset..b.end()));
    t.check(ok, format!("a plain drag on the block moved it right away and the selection followed ({:?}, {:?})", b.map(|b| b.offset), t.doc().wave.sel));
    t.ctrl(Key::Z);
    let b = t.project().tracks[4].blocks.first();
    t.check(b.is_some_and(|b| b.offset == from), "one Ctrl+Z put the dragged block back");
    let end = b.map_or(0, |b| b.end());
    // 121-139: edge trims, with the whole timeline fitted to the window.
    let block_end = end;
    let fit = block_end as f64 / (area(&t).right() - x0(&t) - 60.0) as f64;
    t.app().doc.as_mut().unwrap().wave.view = View { start: 0.0, fpp: fit };
    t.frames(2);
    let blocks = |t: &T| -> Vec<(u64, u64, u64, u64)> { t.project().tracks.iter().flat_map(|t| t.blocks.iter().map(|b| (b.offset, b.start, b.len, b.source.id))).collect() };
    let l4 = lane(&t, 4);
    t.app().doc.as_mut().unwrap().wave.playhead = block_end / 2; // the playhead line wins over an edge it sits on
    t.pointer(x_of(&t, from) + 2.0, l4 + 60.0, None);
    t.frame();
    t.check(t.doc().wave.edge == Some((4, 0, true)), format!("hovering a block's left edge shows the trim handle ({:?})", t.doc().wave.edge));
    t.pointer(x_of(&t, from) + 2.0, l4 + 60.0, Some(true));
    let before = blocks(&t);
    t.pointer(x_of(&t, from) + 30.0, l4 + 60.0, None);
    t.pointer(x_of(&t, from) + 60.0, l4 + 60.0, None);
    t.tap(Key::Z, Modifiers::CTRL); // mid-drag: must be ignored, or the release trims whatever block is at that index
    t.frame();
    t.check(blocks(&t) == before, "Ctrl+Z during an edge drag was ignored");
    t.pointer(x_of(&t, from) + 60.0, l4 + 60.0, Some(false));
    t.settle();
    let b = t.project().tracks[4].blocks.first();
    // It ends in reach of an edge of another track, and sticks to it.
    let ok = n(&t) == 5 && b.is_some_and(|b| b.offset.abs_diff(frame_at(&t, x_of(&t, from) + 58.0)) as f64 <= 12.0 * fit && t.project().tracks[..4].iter().flat_map(|t| &t.blocks).any(|o| [o.offset, o.end()].contains(&b.offset)) && b.start == b.offset - from && b.end() == block_end);
    t.check(ok, format!("dragging the left edge in trimmed the start, on the edge of another track ({from}, {:?})", b.map(|b| (b.offset, b.start, b.len, b.source.id))));
    let rx = x_of(&t, block_end);
    t.pointer(rx - 2.0, l4 + 60.0, None);
    t.pointer(rx - 2.0, l4 + 60.0, Some(true));
    t.pointer(rx - 30.0, l4 + 60.0, None);
    t.pointer(rx - 60.0, l4 + 60.0, None);
    t.pointer(rx - 60.0, l4 + 60.0, Some(false));
    t.settle();
    let b = t.project().tracks[4].blocks.first();
    t.check(b.is_some_and(|b| near(&t, b.end(), frame_at(&t, rx - 58.0)) && b.start == b.offset - from), format!("dragging the right edge in trimmed the end ({:?})", b.map(|b| (b.offset, b.start, b.len, b.source.id))));
    let bx = b.map_or(0.0, |b| x_of(&t, b.offset));
    t.pointer(bx + 1.0, l4 + 60.0, Some(true));
    t.pointer(x_of(&t, from) - 30.0, l4 + 60.0, None);
    t.pointer(x_of(&t, from) - 60.0, l4 + 60.0, None);
    t.pointer(x_of(&t, from) - 60.0, l4 + 60.0, Some(false));
    t.settle();
    let b = t.project().tracks[4].blocks.first();
    t.check(b.is_some_and(|b| b.offset == from && b.start == 0 && b.len > 1000), format!("extending the left edge back stopped at the source start ({:?})", b.map(|b| (b.offset, b.start, b.len, b.source.id))));
    for _ in 0..3 {
        t.ctrl(Key::Z);
    }
    let b = t.project().tracks[4].blocks.first();
    t.check(b.is_some_and(|b| b.offset == from && b.start == 0 && b.end() == block_end) && t.doc().ed.can_undo(), "three Ctrl+Z undid the three trims, one per gesture");
    // 200-205: the selected block dragged right and up to the empty track 3: it stays selected there.
    let (r, id) = {
        let b = &t.project().tracks[4].blocks[0];
        (b.offset..b.end(), t.project().tracks[4].id)
    };
    let doc = t.app().doc.as_mut().unwrap();
    doc.wave.track = id;
    doc.wave.select(r);
    t.frame();
    let (l2, l4) = (lane(&t, 2), lane(&t, 4));
    let sx = x_of(&t, from);
    t.pointer(sx + 100.0, l4 + 60.0, Some(true));
    t.pointer(sx + 300.0, l2 + 60.0, None);
    t.pointer(sx + 300.0, l2 + 60.0, None);
    t.pointer(sx + 300.0, l2 + 60.0, Some(false));
    t.settle();
    let b = t.project().tracks[2].blocks.first();
    let ok = n(&t) == 5 && t.project().tracks[4].blocks.is_empty() && sel_t(&t) == 2 && b.is_some_and(|b| b.offset > from && t.doc().wave.range() == Some(b.offset..b.end()));
    t.check(ok, format!("moving the selected block to track 3 kept it selected there ({:?}, track {})", t.doc().wave.sel, sel_t(&t)));
    t.ctrl(Key::Z);
    t.check(t.project().tracks[4].blocks.first().is_some_and(|b| b.offset == from), "one Ctrl+Z put the block back on track 5");
    // 212-217: the same drag by the strip over the full track 1 lands on a new track under it.
    let (l0, l4) = (lane(&t, 0), lane(&t, 4));
    let (x, sx) = (x0(&t), x_of(&t, from));
    t.pointer(sx + 30.0, l4 + BLOCK_STRIP_H / 2.0, Some(true));
    t.pointer(x + 130.0, l0 + 40.0, None);
    t.pointer(x + 130.0, l0 + 40.0, None);
    t.pointer(x + 130.0, l0 + 40.0, Some(false));
    t.settle();
    t.check(t.project().tracks[5].blocks.is_empty() && sel_t(&t) == 1 && t.doc().wave.sel.len() == 1, format!("the drop landed under track 1 ({:?}, track {})", t.doc().wave.sel, sel_t(&t)));
    t.ctrl(Key::Z);
    t.check(t.project().tracks[4].blocks.first().is_some_and(|b| b.offset == from), "one Ctrl+Z put the block back on track 5");
    t.app().doc.as_mut().unwrap().wave.sel.clear();
    t.frame();
    // 220-224: a drag in the empty gap before track 5's block selects nothing and moves nothing.
    let (sx, l4) = (x_of(&t, from), lane(&t, 4));
    t.pointer(sx - 80.0, l4 + 60.0, Some(true));
    t.pointer(sx - 50.0, l4 + 60.0, None);
    t.pointer(sx - 20.0, l4 + 60.0, None);
    t.pointer(sx - 20.0, l4 + 60.0, Some(false));
    t.settle();
    let ok = t.doc().wave.sel.is_empty() && t.project().tracks[4].blocks.first().is_some_and(|b| b.offset == from);
    t.check(ok, format!("a drag in empty space made no selection and moved no block ({:?})", t.doc().wave.sel));
    // 60: Ctrl+Z until nothing is left to undo.
    let mut undone = 0;
    while t.doc().ed.can_undo() {
        undone += 1;
        t.ctrl(Key::Z);
    }
    let same = expect[0] == fingerprint(t.project());
    // insert, insert, + Track, M, S, 2 cuts (C), cut, fade in, mono, move, delete, + Track, block move, 1 drop (the other one was undone above)
    t.check(undone == 16 && n(&t) == 1 && t.len() == len0 && same, format!("{undone} Ctrl+Z brought back the one track with the exact audio"));
    t.finish();
}

/// The file 4 times as tracks at 0:00, Space plays the mix, then Ctrl+S saves it as WAV (the old
/// `--dev-drive-mix`, for `outils/perf.ps1`).
#[test]
fn drive_mix() {
    let started = Instant::now();
    let mut t = open_sound("mix", false);
    let (len0, name) = (t.len(), t.doc().name.clone());
    let path = t.project().tracks[0].blocks.first().and_then(|b| b.source.info.path.clone()).unwrap_or_default();
    t.note(format!("ok   opened {name} ({len0} frames) in {} ms", started.elapsed().as_millis()));
    let started = Instant::now();
    t.app().doc.as_mut().unwrap().wave.playhead = 0;
    for _ in 0..3 {
        t.app().insert_file(path.clone(), None);
        t.settle();
    }
    t.check(t.project().tracks.len() == 4 && t.len() == len0, format!("3 more tracks added in {} ms", started.elapsed().as_millis()));
    let from = t.doc().wave.playhead;
    let started = Instant::now();
    t.press(Key::Space);
    t.until(5000, |a| a.player.pos() != from);
    t.check(t.playing() && t.pos() > from, format!("Space plays the 4-track mix: sound moved after {} ms", started.elapsed().as_millis()));
    t.wait(1000);
    t.press(Key::Space);
    t.check(!t.playing(), "Space pauses");
    let dir = t.dir.clone();
    let doc = t.app().doc.as_mut().unwrap();
    doc.wave.sel.clear();
    doc.export.folder = dir;
    doc.export.name = "drive mix".into();
    doc.export.format = "wav";
    doc.export.picked = true;
    let target = doc.export.folder.join("drive mix.wav");
    doc.export.confirmed.insert(target);
    let started = Instant::now();
    t.ctrl(Key::S);
    let saved = t.a().status.as_ref().is_some_and(|(s, _)| s.starts_with("Saved to") && s.ends_with("drive mix.wav"));
    t.check(saved, format!("Ctrl+S saved the mix as WAV in {} ms", started.elapsed().as_millis()));
    t.finish();
}

/// A 2 s song: its only block follows the mouse to 30 s (the song grows), back to 0, one undo each.
#[test]
fn a_block_follows_the_mouse_past_the_end_of_the_song() {
    let file = tone_file(&test_dir("drag-far"), "two.wav", 2.0, 44_100, false);
    let mut t = T::new(Setup { name: "drag-far", file: Some(file), ..Default::default() });
    let rate = t.project().sample_rate as u64;
    let len0 = t.len();
    let width = t.doc().wave.area.right() - t.doc().wave.area.left() - HEADER_W;
    // The view shows 40 s; the press is 0.5 s into the block.
    t.app().doc.as_mut().unwrap().wave.view = View { start: 0.0, fpp: (40 * rate) as f64 / width as f64 };
    t.frames(2);
    let w = &t.doc().wave;
    let (x0, y, fpp) = (w.area.left() + HEADER_W, w.lane_top(t.project(), 0) + 60.0, w.view.fpp);
    let at = |secs: f64| x0 + (secs * rate as f64 / fpp) as f32;
    t.drag(&[(at(0.5), y), (at(10.0), y), (at(30.5), y), (at(30.5), y)]);
    let (off, len) = (t.project().tracks[0].blocks[0].offset, t.len());
    t.check(off.abs_diff(30 * rate) <= 2 * fpp as u64 + 1 && len == off + 2 * rate, format!("the block went to 30 s: starts {off}, song {len}"));
    t.ctrl(Key::Z);
    t.check(t.project().tracks[0].blocks[0].offset == 0 && t.len() == len0, "one Ctrl+Z put it back");
    t.drag(&[(at(1.5), y), (at(1.0), y), (at(0.0), y), (at(0.0), y)]);
    t.check(t.project().tracks[0].blocks[0].offset == 0, "dragged left of the start it stays at 0");
    t.finish();
}

/// No modifier keys: a rectangle drawn in empty space selects blocks across tracks, they move and go together
/// (one undo step each), and a click in empty space clears the selection.
#[test]
fn a_marquee_selects_blocks_across_tracks_that_move_and_delete_together() {
    let file = tone_file(&test_dir("marquee"), "tone.wav", 20.0, 44_100, false);
    let mut t = T::new(Setup { name: "marquee", file: Some(file), ..Default::default() });
    let len = t.len();
    let path = t.project().tracks[0].blocks[0].source.info.path.clone().unwrap_or_default();
    // Track 1 cut in three blocks (A, B, C) with C; the same file again as track 2 (D).
    for third in [1, 2] {
        t.app().doc.as_mut().unwrap().wave.playhead = len * third / 3;
        t.press(Key::C);
    }
    t.app().doc.as_mut().unwrap().wave.playhead = 0;
    t.app().insert_file(path, None);
    t.settle();
    t.frames(2);
    let p = t.project();
    t.check(p.tracks.len() == 2 && p.tracks[0].blocks.len() == 3 && p.tracks[1].blocks.len() == 1, "3 blocks on track 1, one on track 2");
    let (x0, fpp) = (t.doc().wave.area.left() + HEADER_W, t.doc().wave.view.fpp);
    let x_of = |t: &T, f: u64| x0 + ((f as f64 - t.doc().wave.view.start) / fpp) as f32;
    let lane = |t: &T, i: usize| t.doc().wave.lane_top(t.project(), i);
    let before = fingerprint(t.project());
    // From the empty row under the tracks, up and left over B, C and D (not A).
    let (below, top) = (lane(&t, 2) + 12.0, lane(&t, 0) + 30.0);
    t.drag(&[(x_of(&t, len * 19 / 20), below), (x_of(&t, len * 3 / 5), below - 40.0), (x_of(&t, len * 2 / 5), top), (x_of(&t, len * 2 / 5), top)]);
    let spans = |t: &T| -> Vec<(usize, u64)> { crate::gui::wave::selected_blocks(t.project(), &t.doc().wave.sel).into_iter().map(|(tr, i)| (tr, t.project().tracks[tr].blocks[i].offset)).collect() };
    let first = spans(&t);
    t.check(first.len() == 3 && first.iter().filter(|s| s.0 == 0).count() == 2 && first.iter().filter(|s| s.0 == 1).count() == 1, format!("the rectangle selected B, C and D on 2 tracks ({first:?})"));
    t.check(super::super::targets(t.doc()).len() == 3, "effects target the 3 selected blocks");
    // Dragging C (selected) by its body moves all three by the same time.
    let moved_by = (44_100.0 / fpp) as f32; // 1 s
    let (cx, cy) = (x_of(&t, len * 5 / 6), lane(&t, 0) + 60.0);
    t.drag(&[(cx, cy), (cx + moved_by / 2.0, cy), (cx + moved_by, cy), (cx + moved_by, cy)]);
    let after = spans(&t);
    let delta: Vec<i64> = first.iter().zip(&after).map(|(a, b)| b.1 as i64 - a.1 as i64).collect();
    let ok = delta.len() == 3 && delta.iter().all(|d| (d - 44_100).unsigned_abs() <= 2 * fpp as u64 + 2) && t.project().tracks[0].blocks[0].offset == 0;
    t.check(ok, format!("dragging one selected block moved the 3 together ({delta:?})"));
    t.check(t.project().tracks[0].blocks.len() == 3, "the cut between B and C is still there");
    t.ctrl(Key::Z);
    t.check(fingerprint(t.project()) == before, "one Ctrl+Z put the 3 blocks back");
    // Re-select them, then Delete removes the 3 in one step.
    t.drag(&[(x_of(&t, len * 19 / 20), below), (x_of(&t, len * 3 / 5), below - 40.0), (x_of(&t, len * 2 / 5), top), (x_of(&t, len * 2 / 5), top)]);
    t.check(t.doc().wave.sel.len() == 3, "the rectangle selected 3 blocks again");
    t.press(Key::Delete);
    let p = t.project();
    t.check(p.tracks.len() == 2 && p.tracks[0].blocks.len() == 1 && p.tracks[1].blocks.is_empty() && t.doc().wave.sel.is_empty(), "Delete removed the 3 selected blocks");
    t.ctrl(Key::Z);
    let p = t.project();
    t.check(p.tracks[0].blocks.len() == 3 && p.tracks[1].blocks.len() == 1 && fingerprint(p) == before, "one Ctrl+Z brought the 3 blocks back");
    // A click in empty space clears the selection.
    t.ctrl(Key::A);
    t.check(t.doc().wave.sel.len() == 4, "Ctrl+A selects every block");
    t.click(x_of(&t, len / 2), below);
    t.check(t.doc().wave.sel.is_empty(), "a click in empty space cleared the selection");
    t.finish();
}

/// Two blocks on tracks 1 and 2, picked with a click and a Shift + click, dragged one track down by the one the playhead is in: each goes one
/// track down, no further than the last track, in one undo step.
#[test]
fn a_group_moves_across_the_tracks_and_back() {
    let file = tone_file(&test_dir("group-lanes"), "tone.wav", 4.0, 44_100, false);
    let mut t = T::new(Setup { name: "group-lanes", file: Some(file), ..Default::default() });
    let rate = t.project().sample_rate as u64;
    for _ in 0..2 {
        let e = crate::core::edit::duplicate_track(t.project(), 0);
        t.app().apply(e);
    }
    let last = t.project().tracks[2].id;
    t.app().doc.as_mut().unwrap().ed.tweak(|p| p.tracks.iter_mut().filter(|x| x.id == last).for_each(|x| x.blocks.clear())).unwrap();
    t.app().doc.as_mut().unwrap().ed.end_tweak();
    let width = t.doc().wave.area.right() - t.doc().wave.area.left() - HEADER_W;
    t.app().doc.as_mut().unwrap().wave.view = View { start: 0.0, fpp: (20 * rate) as f64 / width as f64 };
    t.frames(2);
    let w = &t.doc().wave;
    let (x0, fpp) = (w.area.left() + HEADER_W, w.view.fpp);
    let y = [0, 1, 2].map(|i| w.lane_top(t.project(), i) + 60.0);
    let at = |secs: f64| x0 + (secs * rate as f64 / fpp) as f32;
    let starts = |t: &T| -> Vec<Vec<u64>> { t.project().tracks.iter().map(|x| x.blocks.iter().map(|b| b.offset).collect()).collect() };
    let before = fingerprint(t.project());
    t.click(at(2.0), y[1]);
    t.forget_clicks();
    t.hold(Modifiers::SHIFT);
    t.click(at(2.0), y[0]);
    t.hold(Modifiers::NONE);
    t.frames(2);
    t.check(t.doc().wave.sel.len() == 2, format!("Shift + click added the second block ({:?})", t.doc().wave.sel));
    t.forget_clicks();
    // The mouse goes two tracks down: there is room for one.
    t.drag(&[(at(2.0), y[0]), (at(4.0), y[1]), (at(8.0), y[2]), (at(8.0), y[2])]);
    let now = starts(&t);
    let ok = now.len() == 3 && now[0].is_empty() && now[1..].iter().all(|b| b.len() == 1 && b[0].abs_diff(6 * rate) <= 2 * fpp as u64 + 1);
    t.check(ok && t.doc().wave.sel.len() == 2, format!("both went one track down and 6 s right, still selected ({now:?})"));
    t.ctrl(Key::Z);
    t.check(fingerprint(t.project()) == before, "one Ctrl+Z put them back");
    t.finish();
}

/// Alt + drag copies: the original stays, the copy lands on top, one undo step; Alt released mid-drag keeps it a copy.
#[test]
fn alt_drag_duplicates_a_block() {
    let file = tone_file(&test_dir("alt-copy"), "two.wav", 2.0, 44_100, false);
    let mut t = T::new(Setup { name: "alt-copy", file: Some(file), ..Default::default() });
    let rate = t.project().sample_rate as u64;
    let width = t.doc().wave.area.right() - t.doc().wave.area.left() - HEADER_W;
    t.app().doc.as_mut().unwrap().wave.view = View { start: 0.0, fpp: (20 * rate) as f64 / width as f64 };
    t.frames(2);
    let w = &t.doc().wave;
    let (x0, y, fpp) = (w.area.left() + HEADER_W, w.lane_top(t.project(), 0) + 60.0, w.view.fpp);
    let at = |secs: f64| x0 + (secs * rate as f64 / fpp) as f32;
    let before = fingerprint(t.project());
    t.hold(Modifiers::ALT);
    t.pointer(at(0.5), y, Some(true));
    t.pointer(at(3.0), y, None);
    t.hold(Modifiers::NONE); // Alt let go mid-drag: still a copy
    t.pointer(at(5.5), y, None);
    t.pointer(at(5.5), y, Some(false));
    t.settle();
    let offs: Vec<u64> = t.project().tracks[0].blocks.iter().map(|b| b.offset).collect();
    t.check(offs.len() == 2 && offs[0] == 0 && offs[1].abs_diff(5 * rate) <= 2 * fpp as u64 + 1, format!("two blocks, the original at 0 and a copy at 5 s ({offs:?})"));
    t.ctrl(Key::Z);
    t.check(fingerprint(t.project()) == before, "one Ctrl+Z removed the copy");
    t.finish();
}

/// A dragged block scrolls the view only inside the lanes: over the sound panel it does not.
#[test]
fn a_block_drag_scrolls_only_inside_the_lanes() {
    let file = tone_file(&test_dir("drag-scroll"), "tone.wav", 20.0, 44_100, false);
    let mut t = T::new(Setup { name: "drag-scroll", file: Some(file), ..Default::default() });
    let rate = t.project().sample_rate as u64;
    let width = t.doc().wave.area.right() - t.doc().wave.area.left() - HEADER_W;
    t.app().doc.as_mut().unwrap().wave.view = View { start: 0.0, fpp: (10 * rate) as f64 / width as f64 };
    t.frames(2);
    let w = &t.doc().wave;
    let (x0, y, fpp) = (w.area.left() + HEADER_W, w.lane_top(t.project(), 0) + 60.0, w.view.fpp);
    let panel = t.a().instr.panel;
    t.pointer(x0 + 100.0, y, Some(true));
    t.pointer(x0 + 300.0, y, None);
    t.pointer(panel.center().x, panel.center().y, None);
    for _ in 0..30 {
        t.pointer(panel.center().x, panel.center().y, None);
    }
    t.check(t.doc().wave.view.start == 0.0, format!("over the sound panel the view did not move ({})", t.doc().wave.view.start));
    t.pointer(x0 + 300.0, y, None);
    let right = x0 + t.doc().wave.width - 8.0;
    for _ in 0..10 {
        t.pointer(right, y, None);
    }
    t.check(t.doc().wave.view.start > 0.0, format!("at the right edge of the lanes the view scrolled ({} frames, fpp {fpp})", t.doc().wave.view.start));
    t.pointer(x0 + 300.0, y, Some(false));
    t.settle();
    t.finish();
}

/// Wheel over the lanes = time (the tracks stay), over the track headers = tracks (the time view stays), Ctrl+wheel = zoom at the mouse.
#[test]
fn the_wheel_scrolls_time_over_the_lanes_tracks_over_the_headers_ctrl_zooms() {
    let file = tone_file(&test_dir("wheel"), "tone.wav", 60.0, 44_100, false);
    let mut t = T::new(Setup { name: "wheel", file: Some(file), ..Default::default() });
    let rate = t.project().sample_rate as u64;
    let width = t.doc().wave.area.right() - t.doc().wave.area.left() - HEADER_W;
    t.app().doc.as_mut().unwrap().wave.view = View { start: (20 * rate) as f64, fpp: (10 * rate) as f64 / width as f64 };
    t.frames(2);
    let w = &t.doc().wave;
    let (x, y) = (w.area.left() + HEADER_W + 300.0, w.lane_top(t.project(), 0) + 40.0);
    let (start, fpp) = (t.doc().wave.view.start, t.doc().wave.view.fpp);
    // Enough tracks for the lanes to overflow.
    for k in 1..12 {
        let e = edit::add_track(t.project(), k);
        t.app().doc.as_mut().unwrap().ed.apply(e).unwrap();
    }
    t.frames(2);
    let top = t.doc().wave.lane_top(t.project(), 0);
    t.wheel(x, y, -1.0, Modifiers::NONE);
    t.check(t.doc().wave.view.start > start && t.doc().wave.view.fpp == fpp && t.doc().wave.lane_top(t.project(), 0) == top, format!("wheel over the lanes down moves later in time, the tracks stay ({start} -> {})", t.doc().wave.view.start));
    let start = t.doc().wave.view.start;
    t.wheel(x, y, 1.0, Modifiers::NONE);
    t.check(t.doc().wave.view.start < start, "wheel up goes back in time");
    let start = t.doc().wave.view.start;
    let hx = t.doc().wave.area.left() + HEADER_W / 2.0;
    // Under the rails: over one the wheel turns it.
    t.wheel(hx, y + 34.0, -1.0, Modifiers::NONE);
    t.check(t.doc().wave.view.start == start && t.doc().wave.lane_top(t.project(), 0) < top, "wheel over the track headers scrolls the tracks, the time view stays");
    let (start, at) = (t.doc().wave.view.start, t.doc().wave.view.start + 300.0 * t.doc().wave.view.fpp);
    t.wheel(x, y, 1.0, Modifiers::CTRL);
    let v = t.doc().wave.view;
    t.check(v.fpp < fpp && (v.start + 300.0 * v.fpp - at).abs() <= 2.0 * v.fpp, format!("Ctrl+wheel up zooms in around the mouse ({fpp:.0} -> {:.0}, start {start:.0} -> {:.0})", v.fpp, v.start));
    t.finish();
}

/// A block dragged under the last track (moved, or Alt-copied) makes a new track at the same time; one undo step.
#[test]
fn a_block_dropped_under_the_tracks_makes_a_track() {
    let file = tone_file(&test_dir("new-track-drop"), "two.wav", 2.0, 44_100, false);
    let mut t = T::new(Setup { name: "new-track-drop", file: Some(file), ..Default::default() });
    let rate = t.project().sample_rate as u64;
    let width = t.doc().wave.area.right() - t.doc().wave.area.left() - HEADER_W;
    t.app().doc.as_mut().unwrap().wave.view = View { start: 0.0, fpp: (20 * rate) as f64 / width as f64 };
    t.frames(2);
    let w = &t.doc().wave;
    let (x0, y, fpp) = (w.area.left() + HEADER_W, w.lane_top(t.project(), 0) + 60.0, w.view.fpp);
    let below = w.lane_top(t.project(), 1) + ADD_ROW / 2.0;
    let at = |secs: f64| x0 + (secs * rate as f64 / fpp) as f32;
    let before = fingerprint(t.project());
    // Alt-drag: the copy goes to a new track 1 s later, the original stays.
    t.hold(Modifiers::ALT);
    t.pointer(at(0.5), y, Some(true));
    t.pointer(at(1.0), y + 80.0, None);
    t.pointer(at(1.5), below, None);
    t.pointer(at(1.5), below, Some(false));
    t.hold(Modifiers::NONE);
    t.settle();
    let p = t.project();
    t.check(p.tracks.len() == 2 && p.tracks[0].blocks.len() == 1 && p.tracks[1].blocks.len() == 1, "Alt-drag under the tracks: a copy in a new track, the original stays");
    t.check(p.tracks[1].blocks[0].offset.abs_diff(rate) <= 2 * fpp as u64 + 1, format!("the copy is 1 s later ({})", p.tracks[1].blocks[0].offset));
    t.ctrl(Key::Z);
    t.check(t.project().tracks.len() == 1 && fingerprint(t.project()) == before, "one Ctrl+Z removed the new track");
    // Plain drag: the block leaves track 1 and lands in the new track.
    let below = t.doc().wave.lane_top(t.project(), 1) + ADD_ROW / 2.0;
    t.drag(&[(at(0.5), y), (at(1.0), y + 80.0), (at(1.5), below), (at(1.5), below)]);
    let p = t.project();
    t.check(p.tracks.len() == 2 && p.tracks[0].blocks.is_empty() && p.tracks[1].blocks.len() == 1, "drag under the tracks: the block moved to a new track");
    t.ctrl(Key::Z);
    t.check(t.project().tracks.len() == 1 && fingerprint(t.project()) == before, "one Ctrl+Z put it back");
    t.finish();
}

/// Several selected blocks dragged under the last track all go into the one new track.
#[test]
fn a_group_dropped_under_the_tracks_makes_one_track() {
    let file = tone_file(&test_dir("new-track-group"), "two.wav", 2.0, 44_100, false);
    let mut t = T::new(Setup { name: "new-track-group", file: Some(file), ..Default::default() });
    let rate = t.project().sample_rate as u64;
    t.app().doc.as_mut().unwrap().wave.playhead = rate;
    t.press(Key::C);
    let width = t.doc().wave.area.right() - t.doc().wave.area.left() - HEADER_W;
    t.app().doc.as_mut().unwrap().wave.view = View { start: 0.0, fpp: (20 * rate) as f64 / width as f64 };
    t.frames(2);
    t.ctrl(Key::A);
    t.check(t.doc().wave.sel.len() == 2, "two blocks selected");
    let w = &t.doc().wave;
    let (x0, y, fpp) = (w.area.left() + HEADER_W, w.lane_top(t.project(), 0) + 60.0, w.view.fpp);
    let below = w.lane_top(t.project(), 1) + ADD_ROW / 2.0;
    let at = |secs: f64| x0 + (secs * rate as f64 / fpp) as f32;
    let before = fingerprint(t.project());
    t.drag(&[(at(0.5), y), (at(0.5), y + 80.0), (at(0.5), below), (at(0.5), below)]);
    let p = t.project();
    t.check(p.tracks.len() == 2 && p.tracks[0].blocks.is_empty() && p.tracks[1].blocks.len() == 2, "both blocks went into one new track");
    t.check(p.tracks[1].blocks[0].offset == 0 && p.tracks[1].blocks[1].offset == rate, "at the same time position");
    t.ctrl(Key::Z);
    t.check(t.project().tracks.len() == 1 && fingerprint(t.project()) == before, "one Ctrl+Z put them back");
    t.finish();
}

/// A 20 s song with a cut at 5 s: the playhead line and its ruler head are grabbed within a few pixels and dragged (clamped to the song,
/// playback goes on from the release point); a drag anywhere else still moves the block under it.
#[test]
fn the_playhead_is_grabbed_and_dragged_before_any_block() {
    let file = tone_file(&test_dir("head-drag"), "tone.wav", 20.0, 44_100, false);
    let mut t = T::new(Setup { name: "head-drag", file: Some(file), ..Default::default() });
    let rate = t.project().sample_rate as u64;
    let width = t.doc().wave.area.right() - t.doc().wave.area.left() - HEADER_W;
    t.app().doc.as_mut().unwrap().wave.view = View { start: 0.0, fpp: (24 * rate) as f64 / width as f64 };
    t.app().doc.as_mut().unwrap().wave.playhead = 5 * rate;
    t.press(Key::C);
    t.frames(2);
    let w = &t.doc().wave;
    let (x0, fpp, ruler_y, y) = (w.area.left() + HEADER_W, w.view.fpp, w.area.top() + RULER_H / 2.0, w.lane_top(t.project(), 0) + 60.0);
    let at = |secs: f64| x0 + (secs * rate as f64 / fpp) as f32;
    let tol = 2 * fpp as u64 + 1;
    let before = fingerprint(t.project());
    // Grab the line 3 px off, inside the block: the playhead moves, the block does not.
    t.drag(&[(at(5.0) + 3.0, y), (at(7.0), y), (at(8.0), y), (at(8.0), y)]);
    let head = t.doc().wave.playhead;
    t.check(head.abs_diff(8 * rate) <= tol + (3.0 * fpp) as u64 && fingerprint(t.project()) == before, format!("the line moved the playhead to 8 s ({head}), no block moved"));
    // The head in the ruler, past the end of the song and past the left edge.
    t.drag(&[(at(8.0), ruler_y), (at(15.0), ruler_y), (at(23.0), ruler_y), (at(23.0), ruler_y)]);
    t.check(t.doc().wave.playhead.abs_diff(23 * rate) <= tol + (3.0 * fpp) as u64 && 23 * rate > t.len(), format!("dragged past the end the playhead follows, as a click in the ruler ({})", t.doc().wave.playhead));
    t.drag(&[(at(20.0), ruler_y), (at(5.0), ruler_y), (x0 - 40.0, ruler_y), (x0 - 40.0, ruler_y)]);
    t.check(t.doc().wave.playhead == 0, "dragged left of the start it stops at 0");
    // Playing: playback restarts at the release point.
    t.app().doc.as_mut().unwrap().wave.playhead = 2 * rate;
    t.press(Key::Space);
    t.frames(2);
    t.drag(&[(at(2.0), ruler_y), (at(3.0), ruler_y), (at(12.0), ruler_y), (at(12.0), ruler_y)]);
    let pos = t.pos();
    t.check(t.playing() && pos >= 12 * rate - tol && pos < 14 * rate, format!("playback went on from the release point ({pos})"));
    t.press(Key::Space);
    // Away from the line a drag still moves the block (B starts at 5 s, grabbed by its body).
    t.app().doc.as_mut().unwrap().wave.playhead = 0;
    t.frames(2);
    t.drag(&[(at(10.0), y), (at(12.0), y), (at(13.0), y), (at(13.0), y)]);
    let off = t.project().tracks[0].blocks.last().unwrap().offset;
    t.check(off.abs_diff(8 * rate) <= tol && t.doc().wave.playhead == 0, format!("a drag elsewhere moved the block to 8 s ({off}), not the playhead"));
    t.finish();
}

/// A 20 s song cut at 5 s. A click selects the second block and puts the playhead in it: a drag from the same place moves the block. A double-click
/// on the ruler shows the whole song, another one the view before. A selected block plays alone, until a click elsewhere: the music then goes on.
#[test]
fn a_selected_block_wins_over_the_playhead_and_the_ruler_shows_the_whole_song() {
    let file = tone_file(&test_dir("sel-head"), "tone.wav", 20.0, 44_100, false);
    let mut t = T::new(Setup { name: "sel-head", file: Some(file), ..Default::default() });
    let rate = t.project().sample_rate as u64;
    let width = t.doc().wave.area.right() - t.doc().wave.area.left() - HEADER_W;
    let near = View { start: 0.0, fpp: (24 * rate) as f64 / width as f64 };
    let doc = t.app().doc.as_mut().unwrap();
    (doc.wave.view, doc.wave.playhead) = (near, 5 * rate);
    t.press(Key::C);
    t.frames(2);
    let w = &t.doc().wave;
    let (x0, fpp, ruler_y, y) = (w.area.left() + HEADER_W, w.view.fpp, w.area.top() + RULER_H / 2.0, w.lane_top(t.project(), 0) + 60.0);
    let at = |secs: f64| x0 + (secs * rate as f64 / fpp) as f32;
    let tol = 2 * fpp as u64 + 1;
    t.click(at(10.0), y);
    t.frames(2);
    t.check(t.doc().wave.playhead.abs_diff(10 * rate) <= tol && t.doc().wave.sel.len() == 1, "the click selected the block, the playhead is in it");
    t.forget_clicks();
    t.drag(&[(at(10.0), y), (at(12.0), y), (at(13.0), y), (at(13.0), y)]);
    let off = t.project().tracks[0].blocks.last().unwrap().offset;
    t.check(off.abs_diff(8 * rate) <= tol, format!("a drag from there moved the block ({off})"));
    t.ctrl(Key::Z);

    // Space plays the first block alone; a click on the second one while it plays: the song goes on to its end.
    t.forget_clicks();
    t.click(at(2.0), y);
    t.frames(2);
    t.press(Key::Space);
    t.frames(2);
    t.check(t.playing() && t.a().player.bounds().0 == 5 * rate, format!("the selected block plays ({:?})", t.a().player.bounds()));
    t.forget_clicks();
    t.click(at(7.0), y);
    t.frames(2);
    t.check(t.playing() && t.a().player.bounds().0 == t.len(), format!("clicked meanwhile, a block does not stop the music ({:?})", t.a().player.bounds()));
    t.press(Key::Escape);
    t.frames(2);

    let before = View { start: 2.0 * rate as f64, fpp: fpp / 4.0 };
    t.app().doc.as_mut().unwrap().wave.view = before;
    let whole = |t: &T| t.doc().wave.view.start == 0.0 && (t.doc().wave.visible_frames() - t.len() as f64).abs() < 2.0;
    for (shown, what) in [(true, "the whole song"), (false, "the view before")] {
        t.forget_clicks();
        t.click(x0 + 200.0, ruler_y);
        t.click(x0 + 200.0, ruler_y);
        t.frames(2);
        t.check(whole(&t) == shown && (shown || t.doc().wave.view == before), format!("a double-click on the ruler shows {what}: {:?}", t.doc().wave.view));
    }
    t.finish();
}

/// The last block's end is pulled in then out again, and the selection follows it: Delete leaves nothing.
#[test]
fn the_last_block_is_made_longer_and_stays_selected_after_a_trim() {
    let file = tone_file(&test_dir("last-edge"), "tone.wav", 20.0, 44_100, false);
    let mut t = T::new(Setup { name: "last-edge", file: Some(file), ..Default::default() });
    let rate = t.project().sample_rate as u64;
    let len = t.len();
    let width = t.doc().wave.area.right() - t.doc().wave.area.left() - HEADER_W;
    t.app().doc.as_mut().unwrap().wave.view = View { start: 0.0, fpp: (40 * rate) as f64 / width as f64 };
    t.frames(2);
    let w = &t.doc().wave;
    let (x0, fpp, y) = (w.area.left() + HEADER_W, w.view.fpp, w.lane_top(t.project(), 0) + 60.0);
    let at = |secs: f64| x0 + (secs * rate as f64 / fpp) as f32;
    let tol = 3 * fpp as u64 + 1;
    t.click(at(5.0), y);
    let edge = |t: &mut T, from: f64, to: f64| t.drag(&[(at(from), y), (at((from + to) / 2.0), y), (at(to), y), (at(to), y)]);
    edge(&mut t, 20.0, 14.0);
    let end = t.project().tracks[0].blocks[0].end();
    t.check(end.abs_diff(14 * rate) <= tol && t.doc().wave.range() == Some(0..end), format!("pulled in to 14 s ({end}), selected at its new size"));
    edge(&mut t, 14.0, 16.0);
    let end = t.project().tracks[0].blocks[0].end();
    t.check(end.abs_diff(16 * rate) <= tol, format!("pulled out past the end of the song to 16 s ({end})"));
    edge(&mut t, 16.0, 26.0);
    t.check(t.len() == len, format!("no further than its sound ({} frames)", t.len()));
    t.press(Key::Delete);
    t.check(t.project().tracks.len() == 1 && t.project().tracks[0].blocks.is_empty(), "Delete leaves no piece of it");
    t.finish();
}

/// A block a few pixels wide is moved by its middle, not trimmed.
#[test]
fn a_very_short_block_is_moved_by_its_middle() {
    let file = tone_file(&test_dir("short-block"), "tone.wav", 1.0, 44_100, false);
    let mut t = T::new(Setup { name: "short-block", file: Some(file), ..Default::default() });
    let (rate, len) = (t.project().sample_rate as u64, t.len());
    let doc = t.app().doc.as_mut().unwrap();
    doc.wave.view = View { start: 0.0, fpp: rate as f64 / 7.0 };
    doc.wave.playhead = 60 * rate; // out of the way
    t.frames(2);
    let w = &t.doc().wave;
    let (x, y) = (w.area.left() + HEADER_W + 3.5, w.lane_top(t.project(), 0) + 60.0);
    t.drag(&[(x, y), (x + 40.0, y), (x + 70.0, y), (x + 70.0, y)]);
    let b = &t.project().tracks[0].blocks[0];
    t.check(b.offset.abs_diff(10 * rate) <= rate / 7 + 1 && b.len == len, format!("moved to 10 s with its length ({}, {})", b.offset, b.len));
    t.finish();
}

/// A block dragged toward a neighbour's edge sticks butted to it (to 12 px), stays while the mouse goes on (to 20 px), then
/// follows freely; Alt turns it off.
#[test]
fn a_dragged_block_sticks_to_the_edge_of_its_neighbour() {
    let file = tone_file(&test_dir("snap-edge"), "tone.wav", 20.0, 44_100, false);
    let mut t = T::new(Setup { name: "snap-edge", file: Some(file), ..Default::default() });
    let rate = t.project().sample_rate as u64;
    let width = t.doc().wave.area.right() - t.doc().wave.area.left() - HEADER_W;
    t.app().doc.as_mut().unwrap().wave.view = View { start: 0.0, fpp: (30 * rate) as f64 / width as f64 };
    t.app().doc.as_mut().unwrap().wave.playhead = 5 * rate;
    t.press(Key::C);
    t.frames(2);
    let w = &t.doc().wave;
    let (x0, fpp, y) = (w.area.left() + HEADER_W, w.view.fpp, w.lane_top(t.project(), 0) + 60.0);
    let at = |secs: f64| x0 + (secs * rate as f64 / fpp) as f32;
    let tol = 2 * fpp as u64 + 1;
    let b_off = |t: &T| t.project().tracks[0].blocks.last().unwrap().offset;
    // B (5 s..) goes 3 s right, far from any edge: it follows the mouse exactly.
    t.drag(&[(at(10.0), y), (at(12.0), y), (at(13.0), y), (at(13.0), y)]);
    t.check(b_off(&t).abs_diff(8 * rate) <= tol, format!("far from an edge it follows the mouse ({})", b_off(&t)));
    // Back toward A's end with B's start `px` right of it (negative: past it); the press is 30 px inside B (past the trim zone).
    let (press, start) = (at(8.0) + 30.0, at(8.0));
    let path = |px: &[f32]| -> Vec<(f32, f32)> {
        let mut v = vec![(press, y)];
        v.extend(px.iter().map(|p| (press + at(5.0) + p - start, y)));
        v.push(*v.last().unwrap());
        v
    };
    let (blocks, len) = (|t: &T| t.project().tracks[0].blocks.len(), 20 * rate);
    // Butted blocks of one source join: one block, no gap, no overlap.
    t.drag(&path(&[40.0, 8.0]));
    t.check(blocks(&t) == 1 && t.len() == len, format!("8 px short of A's end B is butted to it: one block, {} long", t.len()));
    t.ctrl(Key::Z);
    t.drag(&path(&[40.0, 8.0, -15.0]));
    t.check(blocks(&t) == 1 && t.len() == len, "15 px past the stuck place it is still butted");
    t.ctrl(Key::Z);
    t.drag(&path(&[40.0, 8.0, -25.0]));
    t.check(blocks(&t) == 1 && t.len() == len, "a little over A it stops at its edge");
    t.ctrl(Key::Z);
    // More than half over A: a track of its own, at the time it was dropped, A untouched.
    t.drag(&path(&[40.0, 8.0, at(1.0) - at(5.0)]));
    let p = t.project();
    t.check(p.tracks.len() == 2 && blocks(&t) == 1 && p.tracks[0].blocks[0].len == 5 * rate && p.tracks[1].blocks[0].offset.abs_diff(rate) <= tol, format!("well over A it lands on a new track ({} tracks)", p.tracks.len()));
    t.ctrl(Key::Z);
    // Free again, then back toward A's end in the same drag: it sticks again.
    t.drag(&path(&[40.0, 8.0, -25.0, -40.0, 40.0, 8.0]));
    t.check(blocks(&t) == 1 && t.len() == len, "after getting free, coming back sticks it again");
    t.ctrl(Key::Z);
    // Alt: no snap (and Alt copies, so the copy lands 8 px short of A's end).
    t.hold(Modifiers::ALT);
    t.drag(&path(&[40.0, 8.0]));
    t.hold(Modifiers::NONE);
    let want = 5 * rate + (8.0 * fpp) as u64;
    t.check(t.project().tracks.iter().flat_map(|t| &t.blocks).any(|b| b.offset.abs_diff(want) <= tol), "with Alt held the copy lands 8 px off, not snapped");
    t.finish();
}

/// Delete on the only track resets it to a brand-new one (same id, no blocks, default settings); one undo brings it back as it was.
#[test]
fn delete_on_the_only_track_resets_it() {
    let file = tone_file(&test_dir("delete-last"), "tone.wav", 2.0, 44_100, false);
    let mut t = T::new(Setup { name: "delete-last", file: Some(file), ..Default::default() });
    let old = t.project().tracks[0].clone();
    t.app().doc.as_mut().unwrap().ed.tweak(|p| (p.tracks[0].volume_db, p.tracks[0].mute, p.tracks[0].name) = (-6.0, true, "Mine".into())).unwrap();
    t.app().doc.as_mut().unwrap().ed.end_tweak();
    t.press(Key::Delete);
    let tr = t.project().tracks[0].clone();
    t.check(t.project().tracks.len() == 1 && tr.id == old.id && tr.blocks.is_empty() && tr.volume_db == 0.0 && !tr.mute && tr.name == "Track 1", "Delete on the only track reset it");
    t.ctrl(Key::Z);
    let tr = t.project().tracks[0].clone();
    t.check(tr.blocks.len() == old.blocks.len() && tr.volume_db == -6.0 && tr.mute && tr.name == "Mine", "one undo brought the old track back");
    t.finish();
}

/// A drag in the ruler makes a loop zone even where there is no block, and its ends stick to block edges within the snap distance only.
#[test]
fn a_ruler_drag_selects_a_zone_anywhere_and_snaps_to_block_edges() {
    // An empty song.
    let mut t = T::new(Setup { name: "zone-empty", ..Default::default() });
    let ry = t.doc().wave.area.top() + RULER_H / 2.0;
    let x = t.doc().wave.area.left() + HEADER_W;
    t.drag(&[(x + 200.0, ry), (x + 400.0, ry), (x + 600.0, ry), (x + 600.0, ry)]);
    t.check(t.doc().wave.zone.as_ref().is_some_and(|z| !z.is_empty()), "a ruler drag in an empty song made a zone");
    t.finish();
    // A 20 s block: the end sticks near its end, not 40 px short of it; Alt turns it off.
    let file = tone_file(&test_dir("zone-snap"), "tone.wav", 20.0, 44_100, false);
    let mut t = T::new(Setup { name: "zone-snap", file: Some(file), ..Default::default() });
    let rate = t.project().sample_rate as u64;
    let width = t.doc().wave.area.right() - t.doc().wave.area.left() - HEADER_W;
    t.app().doc.as_mut().unwrap().wave.view = View { start: 0.0, fpp: (30 * rate) as f64 / width as f64 };
    let (ry, x, fpp) = (t.doc().wave.area.top() + RULER_H / 2.0, t.doc().wave.area.left() + HEADER_W, t.doc().wave.view.fpp);
    let at = |s: f64| x + (s * rate as f64 / fpp) as f32;
    let len = t.len();
    let zone_end = |t: &T| t.doc().wave.zone.as_ref().map(|z| z.end);
    t.drag(&[(at(2.0), ry), (at(10.0), ry), (at(20.0) - 6.0, ry), (at(20.0) - 6.0, ry)]);
    t.check(zone_end(&t) == Some(len), format!("6 px short of the block's end the zone end sticks to it ({:?})", zone_end(&t)));
    t.drag(&[(at(3.0), ry), (at(10.0), ry), (at(20.0) - 100.0, ry), (at(20.0) - 100.0, ry)]);
    t.check(zone_end(&t).is_some_and(|e| e < len - (40.0 * fpp) as u64), format!("100 px short it does not stick ({:?})", zone_end(&t)));
    t.hold(Modifiers::ALT);
    t.drag(&[(at(2.0), ry), (at(10.0), ry), (at(20.0) - 6.0, ry), (at(20.0) - 6.0, ry)]);
    t.hold(Modifiers::NONE);
    t.check(zone_end(&t).is_some_and(|e| e != len), "with Alt held it does not stick");
    t.finish();
}

/// A zone past the end of the song plays silence from its start to its end, then loops (no early stop).
#[test]
fn a_zone_past_the_end_of_the_song_plays_and_loops() {
    let file = tone_file(&test_dir("zone-past"), "tone.wav", 1.0, 44_100, false);
    let mut t = T::new(Setup { name: "zone-past", file: Some(file), ..Default::default() });
    let rate = t.project().sample_rate as u64;
    let zone = 5 * rate..5 * rate + rate / 2;
    t.app().doc.as_mut().unwrap().wave.zone = Some(zone.clone());
    t.app().doc.as_mut().unwrap().wave.playhead = zone.start;
    t.app().queue.push(Action::Loop);
    t.press(Key::Space);
    t.wait(1500);
    let pos = t.pos();
    t.check(t.playing() && (zone.start..=zone.end).contains(&pos) && t.a().player.bounds() == (zone.end, Some(zone.clone())), format!("it plays inside the zone and loops ({pos})"));
    t.press(Key::Space);
    t.finish();
}

/// Delete takes blocks out on three tracks and moves nothing, the playhead neither; one undo brings all back. Delete on a picked
/// gap closes it on its track.
#[test]
fn delete_on_three_tracks_leaves_the_gaps() {
    let file = tone_file(&test_dir("delete-gaps"), "tone.wav", 6.0, 44_100, false);
    let mut t = T::new(Setup { name: "delete-gaps", file: Some(file), ..Default::default() });
    let s = 44_100u64;
    for _ in 0..2 {
        let e = edit::duplicate_track(t.project(), 0);
        t.app().apply(e);
    }
    for at in [2 * s, 4 * s] {
        let e = edit::split_at(t.project(), &[0, 1, 2], at).unwrap();
        t.app().apply(e);
    }
    let ids: Vec<u64> = t.project().tracks.iter().map(|x| x.id).collect();
    let starts = |t: &T| -> Vec<Vec<u64>> { t.project().tracks.iter().map(|x| x.blocks.iter().map(|b| b.offset / s).collect()).collect() };
    let select = |t: &mut T, spans: &[(usize, u64)]| t.app().doc.as_mut().unwrap().wave.sel = spans.iter().map(|&(i, at)| (ids[i], at * s..(at + 2) * s)).collect();
    let before = fingerprint(t.project());
    // The last blocks go: the song is shorter and the playhead stays where it was.
    t.app().doc.as_mut().unwrap().wave.playhead = 5 * s;
    select(&mut t, &[(0, 4), (1, 4), (2, 4), (1, 0)]);
    t.press(Key::Delete);
    t.check(starts(&t) == [vec![0, 2], vec![2], vec![0, 2]] && t.doc().wave.playhead == 5 * s, format!("nothing moved: {:?}, playhead {}", starts(&t), t.doc().wave.playhead));
    t.ctrl(Key::Z);
    t.check(fingerprint(t.project()) == before && starts(&t) == vec![vec![0, 2, 4]; 3] && t.doc().wave.playhead == 5 * s, "one Ctrl+Z brought everything back, playhead included");
    select(&mut t, &[(0, 2), (1, 2), (2, 2)]);
    t.press(Key::Delete);
    t.check(starts(&t) == vec![vec![0, 4]; 3], format!("the middle blocks left their gaps: {:?}", starts(&t)));
    select(&mut t, &[(1, 2)]);
    t.press(Key::Delete);
    t.check(starts(&t) == [vec![0, 4], vec![0, 2], vec![0, 4]], format!("the gap picked on track 2 closed there only: {:?}", starts(&t)));
    t.finish();
}

/// G1: Cut, Copy and Trim take every selected block, on every track; Paste puts them back on as many tracks.
#[test]
fn cut_copy_and_trim_act_on_every_selected_track() {
    let file = tone_file(&test_dir("cut-tracks"), "tone.wav", 6.0, 44_100, false);
    let mut t = T::new(Setup { name: "cut-tracks", file: Some(file.clone()), ..Default::default() });
    t.app().doc.as_mut().unwrap().wave.playhead = 0;
    t.app().insert_file(file, None);
    t.settle();
    let s = 44_100u64;
    for at in [2 * s, 4 * s] {
        let e = edit::split_at(t.project(), &[0, 1], at).unwrap();
        t.app().apply(e);
    }
    let ids: Vec<u64> = t.project().tracks.iter().map(|x| x.id).collect();
    let layout = |t: &T| -> Vec<Vec<(u64, u64)>> { t.project().tracks.iter().map(|x| x.blocks.iter().map(|b| (b.offset / s, b.start / s)).collect()).collect() };
    let before = layout(&t);
    t.check(before == vec![vec![(0, 0), (2, 2), (4, 4)]; 2], format!("two tracks of three blocks ({before:?})"));
    let select = |t: &mut T, spans: &[(usize, u64)]| {
        let w = &mut t.app().doc.as_mut().unwrap().wave;
        w.track = ids[0];
        w.sel = spans.iter().map(|&(i, at)| (ids[i], at * s..(at + 2) * s)).collect();
    };
    select(&mut t, &[(0, 2), (1, 2)]);
    t.ctrl(Key::X);
    t.check(layout(&t) == vec![vec![(0, 0), (4, 4)]; 2], format!("Ctrl+X took the middle block of both tracks ({:?})", layout(&t)));
    t.app().doc.as_mut().unwrap().wave.playhead = 2 * s;
    t.ctrl(Key::V);
    let starts = |t: &T| -> Vec<u64> { t.project().tracks.iter().map(|x| x.len() / s).collect() };
    t.check(t.project().tracks.len() == 2 && starts(&t) == [6, 6], format!("Ctrl+V put both back ({:?})", layout(&t)));
    t.check(t.doc().wave.playhead == 4 * s, "the playhead is after the pasted blocks");
    t.ctrl(Key::Z);
    t.ctrl(Key::Z);
    t.check(layout(&t) == before, "one Ctrl+Z each for the paste and the cut");
    // The selection is on the other track only: it is what gets cut.
    select(&mut t, &[(1, 0)]);
    t.ctrl(Key::X);
    t.check(layout(&t) == [before[0].clone(), vec![(2, 2), (4, 4)]], "a selection on another track is cut too");
    t.ctrl(Key::Z);
    // Trim keeps the selected blocks in time with each other.
    select(&mut t, &[(0, 2), (1, 4)]);
    t.act(Action::Trim);
    t.check(layout(&t) == [vec![(2, 2)], vec![(4, 4)]], format!("Trim kept one block per track, in place ({:?})", layout(&t)));
    t.ctrl(Key::Z);
    t.check(layout(&t) == before, "one Ctrl+Z for the trim");
    t.finish();
}

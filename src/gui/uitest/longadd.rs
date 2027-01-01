//! A long sound added to a song: the bar moves while it works, and Cancel stops it within half a second and leaves the song as it was.

use super::*;
use std::sync::MutexGuard;

/// (offset, source id, start, len) of every block, per track.
type Blocks = Vec<Vec<(u64, u64, u64, u64)>>;

/// What a cancelled add must not change: the format, every block, the edit version and the undo state.
fn state(t: &T) -> (u32, Blocks, u64, bool) {
    let p = t.project();
    (p.sample_rate, p.tracks.iter().map(|t| t.blocks.iter().map(|b| (b.offset, b.source.id, b.start, b.len)).collect()).collect(), t.doc().ed.version(), t.doc().ed.can_undo())
}

/// A 10 minute stereo tone at 48 kHz in a 44.1 kHz song: decoding, converting the song and writing the copy all take a while.
fn long_add_setup(name: &'static str) -> (T, PathBuf, MutexGuard<'static, ()>) {
    let one = crate::core::task::heavy();
    let mut t = T::new(Setup { name, ..Default::default() });
    let dir = t.dir.clone();
    let short = tone_file(&dir, "short.wav", 5.0, 44_100, false);
    t.app().insert_file(short, None);
    t.settle();
    let long = tone_file(&dir, "ten minutes é.wav", 600.0, 48_000, false);
    (t, long, one)
}

#[test]
fn cancel_stops_a_long_add_soon_and_changes_nothing() {
    let (mut t, long, _one) = long_add_setup("long-add-cancel");
    let before = state(&t);
    let mut cancelled_early = false;
    for delay_ms in [0u64, 60, 150, 300] {
        t.app().insert_file(long.clone(), None);
        t.wait(delay_ms);
        if !t.a().busy() {
            break; // it finished before the click: nothing to cancel on this machine
        }
        t.app().doc.as_ref().unwrap().ed.cancel_task();
        // Half a second on a free machine; the tests run side by side on a loaded one.
        let stopped = t.until(2_000, |a| !a.busy());
        t.check(stopped, format!("cancel after {delay_ms} ms stopped the add"));
        t.settle();
        t.check(t.a().dialog.is_none(), "a cancel is not an error");
        if state(&t) == before {
            cancelled_early = true;
            continue;
        }
        // The add ended between the busy() check and the click: it must be whole (one new track, one undo step), never half.
        let (p, ed_can_undo) = (t.project(), t.doc().ed.can_undo());
        t.check(p.tracks.len() == before.1.len() + 1 && p.tracks.last().is_some_and(|k| k.blocks.len() == 1) && ed_can_undo, format!("an add that ended as the cancel arrived (after {delay_ms} ms) is whole"));
        break; // the song is no longer the baseline
    }
    t.check(cancelled_early, "a cancel sent right after the add started stopped it and changed nothing");
    t.finish();
}

#[test]
fn the_bar_moves_before_the_end_of_a_long_add() {
    let (mut t, long, _one) = long_add_setup("long-add-bar");
    t.app().insert_file(long, None);
    let (mut seen, mut steps) = (Vec::<f32>::new(), 0);
    while t.a().busy() && steps < 3_000 {
        t.frame();
        steps += 1;
        if let Some((_, p)) = t.a().doc.as_ref().and_then(|d| d.ed.task_status()) {
            // The work stays where the bar has just left 0 until a frame has drawn it, then goes on to its end.
            t.doc().ed.hold_task(if p > 0.0 { f32::INFINITY } else { f32::MIN_POSITIVE });
            seen.push(p);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let first_moving = seen.iter().position(|p| *p > 0.0);
    t.check(first_moving.is_some_and(|i| i + 1 < seen.len()), format!("the bar left 0 % before the task ended ({} samples, first above 0 at {first_moving:?})", seen.len()));
    t.check(seen.windows(2).all(|w| w[1] + 1e-6 >= w[0]), format!("the bar never goes back: {seen:?}"));
    t.finish();
}

#[test]
fn a_running_task_does_not_move_anything_above_the_status_row() {
    let (mut t, long, _one) = long_add_setup("long-add-layout");
    t.frames(3);
    let area = t.doc().wave.area;
    t.app().insert_file(long, None);
    // The work waits until enough frames are drawn beside it.
    assert!(t.until(30_000, |a| a.doc.as_ref().is_some_and(|d| d.ed.task_status().is_some())), "the add never started");
    t.doc().ed.hold_task(0.0);
    let mut busy_frames = 0;
    let mut moved = Vec::new();
    let mut message_seen = false;
    while t.a().busy() && busy_frames < 3_000 {
        t.frame();
        busy_frames += 1;
        if busy_frames == 10 {
            t.doc().ed.hold_task(f32::INFINITY);
        }
        if busy_frames == 3 {
            t.app().set_status("Wait for the current task to finish.");
        }
        if busy_frames > 4 && t.a().busy() {
            use egui_kittest::kittest::Queryable;
            message_seen |= t.h.query_by_label_contains("Wait for the current").is_some();
        }
        if t.a().busy() && t.doc().wave.area != area {
            moved.push((busy_frames, t.doc().wave.area));
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    t.frames(3);
    t.check(busy_frames > 3, format!("{busy_frames} frames drawn while the task ran"));
    t.check(moved.is_empty(), format!("the track area stayed at {area:?} while the task ran (moved: {:?})", moved.first()));
    t.check(t.doc().wave.area == area, "and it is where it was after the task");
    t.check(message_seen, "a status message still shows beside the running task");
    t.finish();
}

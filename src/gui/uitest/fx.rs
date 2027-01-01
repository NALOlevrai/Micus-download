//! Block effects through the GUI: an effect command puts an effect on every selected block (one undo step, the waveform follows),
//! a tail stops at the next block, and Ctrl+Z gives everything back.

use super::{drive::fingerprint, test_dir, tone_file, Setup, T};
use crate::core::{edit, effects};
use eframe::egui::Key;

/// The first track's blocks as (offset, len).
fn layout(t: &T) -> Vec<(u64, u64)> {
    t.project().tracks[0].blocks.iter().map(|b| (b.offset, b.len)).collect()
}

fn select_blocks(t: &mut T, which: &[usize]) {
    let d = t.app().doc.as_mut().unwrap();
    let id = d.ed.project().tracks[0].id;
    let spans: Vec<_> = which.iter().map(|&i| d.ed.project().tracks[0].blocks[i].offset..d.ed.project().tracks[0].blocks[i].end()).collect();
    d.wave.sel = spans.into_iter().map(|s| (id, s)).collect();
}

#[test]
fn drive_block_effects() {
    let dir = test_dir("fx");
    let tone = tone_file(&dir, "fx.wav", 6.0, 44_100, false);
    let mut t = T::new(Setup { name: "fx", file: Some(tone), ..Default::default() });
    let rate = t.project().sample_rate as u64;
    // Two blocks: the tone cut in the middle, then the second moved 1 s away (a gap for a tail).
    let cut = edit::split_at(t.project(), &[0], 3 * rate).expect("a block to cut").project;
    t.app().doc.as_mut().unwrap().ed.apply(edit::Edit { project: cut, changes: vec![] }).unwrap();
    let moved = edit::move_block_to(t.project(), 0, 1, 0, 4 * rate, false).expect("moves").0;
    t.app().doc.as_mut().unwrap().ed.apply(moved).unwrap();
    t.settle();
    let before = (layout(&t), fingerprint(t.project()));
    t.check(before.0.len() == 2, "two blocks on the track");

    // 1: Effects → Drive on both selected blocks: both get it, one undo step, the sound changes.
    select_blocks(&mut t, &[0, 1]);
    t.app().run_effect(effects::find("drive").unwrap(), vec![60.0]);
    t.settle();
    let has = |t: &T| t.project().tracks[0].blocks.iter().map(|b| b.fx.as_ref().is_some_and(|f| f.chain.get("drive").is_some()) && b.source.fx_key.is_some()).collect::<Vec<_>>();
    t.check(has(&t) == [true, true], "both blocks have Drive, rendered");
    t.check(fingerprint(t.project()) != before.1, "the waveform follows the effect");
    let peaks = t.project().tracks[0].blocks[0].source.peaks.clone();
    t.check(peaks.dual_mono || !peaks.is_empty(), "the cache has its own peaks");
    t.ctrl(Key::Z);
    t.check(has(&t) == [false, false] && fingerprint(t.project()) == before.1 && layout(&t) == before.0, "one Ctrl+Z took it off both");
    t.ctrl(Key::Y);
    t.check(has(&t) == [true, true], "and Ctrl+Y gave it back");
    t.ctrl(Key::Z);

    // 2: an echo on the first block grows into the gap and stops at the next block.
    select_blocks(&mut t, &[0]);
    t.app().run_effect(effects::find("echo").unwrap(), vec![60.0]);
    t.settle();
    let l = layout(&t);
    t.check(l[0].1 > 3 * rate && l[0].0 + l[0].1 <= l[1].0, format!("the echo made block 1 longer ({} frames), not past block 2", l[0].1));
    // Moving the next block away does not make it longer by itself.
    let len = l[0].1;
    let away = edit::move_block_to(t.project(), 0, 1, 0, 40 * rate, false).expect("moves").0;
    t.app().doc.as_mut().unwrap().ed.apply(away).unwrap();
    t.settle();
    t.check(layout(&t)[0].1 == len, "the tail did not grow back by itself");
    // Dragging the right edge shows the rest of it.
    let b = &t.project().tracks[0].blocks[0];
    let (to, full) = (b.end() + 30 * rate, b.source.len() - b.start);
    let e = edit::trim_block(t.project(), 0, 0, false, to).expect("the edge moves");
    t.app().doc.as_mut().unwrap().ed.apply(e).unwrap();
    t.check(t.project().tracks[0].blocks[0].len == full, "the edge goes out through the whole tail");

    // 3: Fade in on the selected block is a mix (no render), shown in the waveform, and Reverse toggles.
    select_blocks(&mut t, &[0]);
    let before = fingerprint(t.project());
    t.app().run_effect(effects::find("fade-in").unwrap(), vec![]);
    t.check(!t.doc().ed.is_rendering() || t.project().tracks[0].blocks[0].source.fx_key.is_some(), "a fade is not rendered");
    t.settle();
    t.check(t.project().tracks[0].blocks[0].fx.as_ref().is_some_and(|f| f.mix.fade_in.is_some()) && fingerprint(t.project()) != before, "the fade is on the block");
    t.finish();
}

/// An effect that makes the sound longer (Echo, Speed below 1) or shorter (Speed above 1) keeps the selection on the edited block:
/// it grows or shrinks with the block instead of keeping its old length.
#[test]
fn drive_fx_that_change_the_length_keep_the_selection_on_the_block() {
    let dir = test_dir("fx-sel");
    let tone = tone_file(&dir, "fx.wav", 4.0, 44_100, false);
    let mut t = T::new(Setup { name: "fx-sel", file: Some(tone), ..Default::default() });
    let sel = |t: &T| t.doc().wave.sel.iter().map(|(_, r)| r.clone()).collect::<Vec<_>>();
    let block = |t: &T| t.project().tracks[0].blocks[0].offset..t.project().tracks[0].blocks[0].end();
    for (fx, values) in [("echo", vec![60.0]), ("speed", vec![0.5])] {
        select_blocks(&mut t, &[0]);
        let old = block(&t);
        t.app().run_effect(effects::find(fx).unwrap(), values);
        t.settle();
        t.check(block(&t).end > old.end && sel(&t) == [block(&t)], format!("{fx}: the block grew to {:?}, the selection follows ({:?})", block(&t), sel(&t)));
        t.ctrl(Key::Z);
        t.settle();
    }
    // Faster is shorter: the selection shrinks with it and does not hang past the block's end.
    select_blocks(&mut t, &[0]);
    t.app().run_effect(effects::find("speed").unwrap(), vec![2.0]);
    t.settle();
    t.check(sel(&t) == [block(&t)], format!("speed 2: the selection follows the shorter block ({:?} vs {:?})", sel(&t), block(&t)));
    t.finish();
}

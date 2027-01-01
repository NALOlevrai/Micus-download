//! The right-click bubble of a block: it opens centred under the block, renames, duplicates, reverses, deletes, and closes on Esc, a press
//! outside, and any change it did not make. The effects of the block it selects are in the right panel, tested here too.

use super::{drive::fingerprint, test_dir, tone_file, Setup, T};
use crate::core::{edit, model::Block};
use crate::gui::{
    bubble::ctl,
    fx_rows,
    tracks::HEADER_W,
};
use crate::gui::bubble::ACTIONS;
use eframe::egui::{Key, Pos2};

/// Screen position of the middle of block `i` of track 0 (a little under its top strip).
fn block_at(t: &T, i: usize) -> (f32, f32) {
    let (d, p) = (t.doc(), t.project());
    let b = &p.tracks[0].blocks[i];
    let mid = b.offset + b.len / 2;
    (d.wave.area.left() + HEADER_W + ((mid as f64 - d.wave.view.start) / d.wave.view.fpp) as f32, d.wave.lane_top(p, 0) + 40.0)
}

fn spot(t: &T, id: &str) -> Pos2 {
    ctl(&t.a().ctx, id).unwrap_or_else(|| panic!("the bubble did not draw {id}")).center()
}

fn open(t: &T) -> bool {
    t.doc().wave.bubble.is_some()
}

fn fx(t: &T, i: usize) -> Option<std::sync::Arc<crate::core::effects::chain::BlockFx>> {
    t.project().tracks[0].blocks[i].fx.clone()
}

fn click_on(t: &mut T, id: &str) {
    let p = spot(t, id);
    t.click(p.x, p.y);
}

/// The same in the right panel's effects.
fn row(t: &T, id: &str) -> Pos2 {
    fx_rows::ctl(&t.a().ctx, id).unwrap_or_else(|| panic!("the panel did not draw {id}")).center()
}

fn press_row(t: &mut T, id: &str) {
    let p = row(t, id);
    t.click(p.x, p.y);
    t.settle();
    t.frames(2);
}

#[test]
fn drive_block_bubble() {
    let dir = test_dir("bubble");
    let tone = tone_file(&dir, "bubble.wav", 6.0, 44_100, false);
    let mut t = T::new(Setup { name: "bubble", file: Some(tone), ..Default::default() });
    let rate = t.project().sample_rate as u64;
    // Two blocks: the tone cut in the middle, the second moved 1 s away.
    let cut = edit::split_at(t.project(), &[0], 3 * rate).expect("a block to cut").project;
    t.app().doc.as_mut().unwrap().ed.apply(edit::Edit { project: cut, changes: vec![] }).unwrap();
    let moved = edit::move_block_to(t.project(), 0, 1, 0, 4 * rate, false).expect("moves").0;
    t.app().doc.as_mut().unwrap().ed.apply(moved).unwrap();
    t.settle();
    t.frames(3);
    let plain = fingerprint(t.project());

    // 1: a right-click on a block opens the bubble under it, selects it, and does not move the playhead.
    let head = t.doc().wave.playhead;
    let (x, y) = block_at(&t, 0);
    t.right_click(x, y);
    let b0 = t.project().tracks[0].blocks[0].offset;
    t.check(open(&t) && t.doc().wave.bubble.as_ref().is_some_and(|b| b.offset == b0), "a right-click on block 1 opened its bubble");
    t.check(t.doc().wave.sel.len() == 1 && t.doc().wave.playhead == head, "the block is selected, the playhead stayed");
    let below = ctl(&t.a().ctx, "name").unwrap().top() > t.doc().wave.lane_top(t.project(), 0);
    t.check(below, "the bubble is drawn under the lane's top");

    // 2: small, centred under its block, with no effects in it: they are in the panel, on the block's side.
    let bx = ctl(&t.a().ctx, "box").unwrap();
    t.check((bx.center().x - x).abs() < 1.0 && bx.width() < 220.0 && bx.height() < 400.0, format!("small and centred under the block ({bx:?}, the block's middle is at {x})"));
    t.check(["name", "act:duplicate", "act:delete"].iter().all(|id| (spot(&t, id).x - bx.center().x).abs() < 1.0), "everything in it is centred");
    press_row(&mut t, "add");
    press_row(&mut t, "chip:drive");
    t.check(fx(&t, 0).is_some_and(|f| f.chain.get("drive").is_some()) && fx(&t, 1).is_none(), "the panel's + Effect is for the block that was clicked");
    t.check(!open(&t) && t.doc().wave.playhead == head, "a press in the panel closed the bubble, the playhead stayed");
    press_row(&mut t, "x:drive");
    t.check(fx(&t, 0).is_none() && fingerprint(t.project()) == plain, "taken off: a plain block, the original waveform");
    t.right_click(x, y);

    // 5: Reverse toggles.
    click_on(&mut t, "act:reverse");
    t.settle();
    t.check(fx(&t, 0).is_some_and(|f| f.chain.get("reverse").is_some()) && open(&t), "Reverse is a step, the bubble stays");
    click_on(&mut t, "act:reverse");
    t.settle();
    t.check(fx(&t, 0).is_none_or(|f| f.chain.get("reverse").is_none()) && open(&t), "a second Reverse takes it off, the bubble stays");

    // 6: Esc, a press outside and another block's right-click.
    t.press(Key::Escape);
    t.check(!open(&t), "Esc closed the bubble");
    t.right_click(x, y);
    t.check(open(&t), "a new right-click opened it again");
    let (x1, y1) = block_at(&t, 1);
    t.right_click(x1, y1);
    let b1 = t.project().tracks[0].blocks[1].offset;
    t.check(t.doc().wave.bubble.as_ref().is_some_and(|b| b.offset == b1), "a right-click on block 2 moved the bubble there");
    let area = t.doc().wave.area;
    t.click(area.left() + HEADER_W + 5.0, area.bottom() - 4.0);
    t.check(!open(&t), "a press outside closed it");
    t.right_click(x, y);
    let again = t.project().clone();
    let e = edit::move_block_to(&again, 0, 1, 0, 5 * rate, false).expect("moves").0;
    t.app().doc.as_mut().unwrap().ed.apply(e).unwrap();
    t.frames(2);
    t.check(!open(&t), "a change the bubble did not make closed it");

    // 7: Duplicate (a copy right after, same effects), Use as sound, Delete.
    let (x, y) = block_at(&t, 0);
    t.click(x, y);
    press_row(&mut t, "chip:drive");
    t.right_click(x, y);
    let n = t.project().tracks[0].blocks.len();
    click_on(&mut t, "act:duplicate");
    t.settle();
    // Its neighbour is right there: the copy is on a new track, right after it in time.
    let blocks: Vec<&Block> = t.project().tracks[..2].iter().flat_map(|t| &t.blocks).collect();
    let copies = blocks.iter().filter(|b| b.fx.as_ref().is_some_and(|f| f.chain.get("drive").is_some())).count();
    t.check(blocks.len() == n + 1 && copies == 2 && !open(&t), format!("Duplicate made a copy with Drive ({} blocks, {copies} with Drive), the bubble closed", blocks.len()));
    let (x, y) = block_at(&t, 0);
    t.right_click(x, y);
    let n = t.project().tracks[0].blocks.len();
    click_on(&mut t, "act:delete");
    t.settle();
    t.check(t.project().tracks[0].blocks.len() == n - 1 && !open(&t), "Delete removed the block and closed the bubble");
    t.ctrl(Key::Z);
    t.check(t.project().tracks[0].blocks.len() == n, "Ctrl+Z brought it back");
    let (x, y) = block_at(&t, 0);
    t.right_click(x, y);
    click_on(&mut t, "act:sound");
    t.settle();
    t.check(!open(&t), "Use as sample closed the bubble");
    t.check(ACTIONS.contains(&("sound", "Use as sample")) && !ACTIONS.iter().any(|(id, _)| *id == "rename"), "the action is called Use as sample and there is no Rename row");

    // 8: the name in the header is a field: typed live (no Enter), one undo step, Esc gives the old name back, a click away keeps it.
    let (x, y) = block_at(&t, 0);
    t.right_click(x, y);
    let label = |t: &T, i: usize| t.project().tracks[0].blocks[i].label();
    let (old, other) = (label(&t, 0), label(&t, 1));
    click_on(&mut t, "name");
    t.key(Key::A, eframe::egui::Modifiers::CTRL);
    t.type_text("K");
    t.check(label(&t, 0) == "K" && open(&t), "the name follows the first key, no Enter, the bubble stays open");
    t.type_text("ick");
    t.check(label(&t, 0) == "Kick" && label(&t, 1) == other && open(&t), "Kick: this block only, the bubble did not close itself");
    t.press(Key::Escape);
    t.check(label(&t, 0) == old && open(&t), format!("Esc gave the old name back ({})", label(&t, 0)));
    click_on(&mut t, "name");
    t.key(Key::A, eframe::egui::Modifiers::CTRL);
    t.type_text("Sna");
    t.type_text("re");
    let away = row(&t, "add");
    t.click(away.x, away.y - 200.0);
    t.check(label(&t, 0) == "Snare" && !open(&t), "a click away keeps the name");
    t.ctrl(Key::Z);
    t.check(label(&t, 0) == old, format!("one Ctrl+Z took the whole rename back ({})", label(&t, 0)));
    t.ctrl(Key::Y);
    t.check(label(&t, 0) == "Snare", "Ctrl+Y gave it again");

    // 9: wheel on a bar: 1% a notch, one undo step for the burst, the timeline stays; middle-click gives the default.
    let (x, y) = block_at(&t, 0);
    t.click(x, y);
    t.frames(2);
    let echo = |t: &T| fx(t, 0).and_then(|f| f.chain.get("echo").map(|s| s.values[0]));
    if fx_rows::ctl(&t.a().ctx, "chip:echo").is_none() {
        press_row(&mut t, "add");
    }
    press_row(&mut t, "chip:echo");
    let (k, view, lane) = (row(&t, "bar:echo:0"), t.doc().wave.view.start, t.doc().wave.lane_top(t.project(), 0));
    let start = echo(&t).unwrap();
    for _ in 0..3 {
        t.wheel(k.x, k.y, 1.0, eframe::egui::Modifiers::NONE);
    }
    let up = echo(&t).unwrap();
    t.check(up > start, format!("3 notches up raised Echo ({start:.0} → {up:.0})"));
    t.check(t.doc().wave.view.start == view && t.doc().wave.lane_top(t.project(), 0) == lane, "the timeline did not move");
    t.pointer(k.x - 120.0, k.y, None);
    t.frames(2);
    t.settle();
    t.ctrl(Key::Z);
    t.check(echo(&t) == Some(start), "one Ctrl+Z took the whole burst back");
    t.ctrl(Key::Y);
    let (x, y) = block_at(&t, 0);
    t.click(x, y);
    t.forget_clicks();
    let k = row(&t, "bar:echo:0");
    t.middle_click(k.x, k.y);
    t.settle();
    t.check(echo(&t) == Some(50.0), "a middle-click put the default back");
    t.ctrl(Key::Z);
    t.check(echo(&t) == Some(up), "and was one undo step");
    t.finish();
}

/// The volume line on a block is the block's Volume setting: one drag is one undo step, the panel shows the same setting,
/// and a press anywhere else on the block still moves it.
#[test]
fn drive_block_volume_line() {
    let dir = test_dir("volume-line");
    let tone = tone_file(&dir, "line.wav", 6.0, 44_100, false);
    let mut t = T::new(Setup { name: "volume-line", file: Some(tone), ..Default::default() });
    let rate = t.project().sample_rate as u64;
    let cut = edit::split_at(t.project(), &[0], 3 * rate).expect("a block to cut").project;
    t.app().doc.as_mut().unwrap().ed.apply(edit::Edit { project: cut, changes: vec![] }).unwrap();
    let moved = edit::move_block_to(t.project(), 0, 1, 0, 4 * rate, false).expect("moves").0;
    t.app().doc.as_mut().unwrap().ed.apply(moved).unwrap();
    t.settle();
    t.frames(3);
    let plain = fingerprint(t.project());
    let line = |t: &T, db: f32| {
        let (d, p) = (t.doc(), t.project());
        let top = d.wave.lane_top(p, 0);
        crate::gui::wave::vol_y(top, d.wave.height(p.tracks[0].id), db)
    };
    let vol = |t: &T, i: usize| fx(t, i).and_then(|f| f.mix.volume_db).map(|s| s.value);

    // A drag from the line (0 dB, no setting yet) down creates Volume below 0 dB, on this block only; one Ctrl+Z gives it all back.
    let (x, _) = block_at(&t, 0);
    let y0 = line(&t, 0.0);
    t.drag(&[(x, y0), (x, y0 + 8.0), (x, y0 + 30.0), (x, y0 + 30.0)]);
    t.settle();
    let v = vol(&t, 0).unwrap_or(0.0);
    t.check(v < -5.0 && vol(&t, 1).is_none() && t.project().tracks[0].blocks[0].offset == 0, format!("dragging the line down set Volume to {v:.1} dB on block 1 only, the block did not move"));
    t.check((line(&t, v) - (y0 + 30.0)).abs() < 1.0, format!("the line is where the mouse was let go ({} for {}, from {y0})", line(&t, v), y0 + 30.0));
    t.check(fingerprint(t.project()) != plain, "the waveform follows the gain");
    // The panel lists the same setting: its bar is where the line put it, and dragging it moves the line's value.
    let (bx, by) = block_at(&t, 0);
    t.click(bx, by);
    t.app().doc.as_mut().unwrap().wave.playhead = 0; // off the line that is dragged below
    t.frames(2);
    let k = row(&t, "bar:amplify:0");
    t.drag(&[(k.x, k.y), (k.x + 15.0, k.y), (k.x + 40.0, k.y)]);
    t.settle();
    let up = vol(&t, 0).unwrap();
    t.check(up > v, format!("the panel's Volume bar moved the same setting ({v:.1} -> {up:.1} dB)"));
    t.press(Key::Escape);
    t.ctrl(Key::Z);
    t.check(vol(&t, 0) == Some(v), "one Ctrl+Z undid the bar drag only");
    t.ctrl(Key::Z);
    t.check(vol(&t, 0).is_none() && fingerprint(t.project()) == plain, "one more Ctrl+Z undid the whole line drag");

    // Double-click on the line: back to 0 dB.
    t.drag(&[(x, y0), (x, y0 + 8.0), (x, y0 + 30.0), (x, y0 + 30.0)]);
    t.settle();
    let y = line(&t, vol(&t, 0).unwrap());
    t.forget_clicks();
    t.click(x, y);
    t.click(x, y);
    t.settle();
    t.check(vol(&t, 0) == Some(0.0), format!("a double-click on the line put 0 dB back ({:?})", vol(&t, 0)));
    // Middle click does the same.
    t.drag(&[(x, y0), (x, y0 + 8.0), (x, y0 + 30.0), (x, y0 + 30.0)]);
    t.settle();
    let y = line(&t, vol(&t, 0).unwrap());
    t.forget_clicks();
    t.middle_click(x, y);
    t.settle();
    t.check(vol(&t, 0) == Some(0.0), format!("a middle click on the line put 0 dB back ({:?})", vol(&t, 0)));

    t.app().doc.as_mut().unwrap().wave.playhead = 0;
    // A press above or below the line still moves the block (block 1 is below its line, block 0 above it).
    let (x1, _) = block_at(&t, 1);
    let (o0, o1) = (t.project().tracks[0].blocks[0].offset, t.project().tracks[0].blocks[1].offset);
    let ya = line(&t, 0.0) - 20.0;
    t.drag(&[(x, ya), (x + 10.0, ya), (x + 40.0, ya), (x + 40.0, ya)]);
    t.settle();
    t.check(t.project().tracks[0].blocks[0].offset > o0, format!("a press above the line moved block 1 ({o0} -> {}, tracks {}, sel {:?})", t.project().tracks[0].blocks[0].offset, t.project().tracks.len(), t.doc().wave.sel));
    let yb = line(&t, 0.0) + 20.0;
    t.drag(&[(x1, yb), (x1 + 10.0, yb), (x1 + 40.0, yb), (x1 + 40.0, yb)]);
    t.settle();
    t.check(t.project().tracks[0].blocks[1].offset > o1, "a press below the line moved block 2");
    t.finish();
}

/// Several selected blocks: Ctrl+click and Ctrl+drag build the selection, the panel shows the union of their effects (mixed bars show
/// "—" and ticks, an effect only some blocks have shows n/N), a bar sets one value on all of them in one undo step.
#[test]
fn drive_bubble_for_several_blocks() {
    use crate::core::effects::chain;
    use eframe::egui::Modifiers;
    let dir = test_dir("bubble-many");
    let tone = tone_file(&dir, "many.wav", 6.0, 44_100, false);
    let mut t = T::new(Setup { name: "bubble-many", file: Some(tone), ..Default::default() });
    let rate = t.project().sample_rate;
    for s in [2, 4] {
        let cut = edit::split_at(t.project(), &[0], s * rate as u64).expect("a block to cut").project;
        t.app().doc.as_mut().unwrap().ed.apply(edit::Edit { project: cut, changes: vec![] }).unwrap();
    }
    // Echo 30 on block 1, Echo 80 on block 2, none on block 3.
    for (i, v) in [(0, 30.0), (1, 80.0)] {
        let e = edit::set_fx(t.project(), &[(0, i)], |fx| chain::add(fx, "echo", &[v], rate)).expect("echo");
        t.app().doc.as_mut().unwrap().ed.apply(e).unwrap();
    }
    t.settle();
    t.frames(3);
    t.check(t.project().tracks[0].blocks.len() == 3, "three blocks");
    let echo = |t: &T, i: usize| fx(t, i).and_then(|f| f.chain.get("echo").map(|s| s.values[0]));

    // Ctrl+click adds and removes blocks; the playhead stays.
    let head = t.doc().wave.playhead;
    t.hold(Modifiers::CTRL);
    for i in 0..3 {
        let (x, y) = block_at(&t, i);
        t.click(x, y);
    }
    t.check(t.doc().wave.sel.len() == 3 && t.doc().wave.playhead == head, "three Ctrl+clicks selected the three blocks, the playhead stayed");
    let (x1, y1) = block_at(&t, 1);
    t.click(x1, y1);
    t.check(t.doc().wave.sel.len() == 2, "a Ctrl+click on a selected block took it out");
    t.forget_clicks(); // two clicks in a row on one spot would be a double-click
    t.click(x1, y1);
    t.hold(Modifiers::NONE);
    t.check(t.doc().wave.sel.len() == 3, "and again put it back");

    // A right-click on a selected block opens one bubble for all three.
    let (x2, y2) = block_at(&t, 2);
    t.right_click(x2, y2);
    t.check(open(&t) && t.doc().wave.bubble.as_ref().is_some_and(|b| b.is_many()) && t.doc().wave.sel.len() == 3, "the bubble is for the three blocks, the selection stayed");
    t.check(fx_rows::ctl(&t.a().ctx, "bar:echo:0").is_some(), "the panel lists Echo although only two blocks have it");
    t.check(fx_rows::ctl(&t.a().ctx, "held:echo").is_some(), "Echo is marked n/N (2/3)");
    t.check(fx_rows::ctl(&t.a().ctx, "mixed:echo:0").is_some(), "its bar is mixed (\"—\" and a tick per block)");
    t.check(ctl(&t.a().ctx, "act:reverse").is_some() && ctl(&t.a().ctx, "act:duplicate").is_none(), "what works on several blocks is offered, not Duplicate");

    // A bar drag sets one value on all three (adding Echo to block 3), in one undo step.
    let before = fingerprint(t.project());
    let k = row(&t, "bar:echo:0");
    t.drag(&[(k.x, k.y), (k.x + 20.0, k.y), (k.x + 50.0, k.y)]);
    t.settle();
    let (a, b, c) = (echo(&t, 0), echo(&t, 1), echo(&t, 2));
    t.check(a.is_some() && a == b && b == c, format!("one value on every block ({a:?} {b:?} {c:?})"));
    t.ctrl(Key::Z);
    t.check(echo(&t, 0) == Some(30.0) && echo(&t, 1) == Some(80.0) && echo(&t, 2).is_none() && fingerprint(t.project()) == before, "one Ctrl+Z gave back all three blocks");

    // Ctrl+drag from empty space adds the rectangle's blocks to the selection.
    let (x0, y0) = block_at(&t, 0);
    t.click(x0, y0);
    t.check(t.doc().wave.sel.len() == 1, "a plain click selected block 1 alone");
    let below = t.doc().wave.lane_top(t.project(), 1) + 12.0;
    t.hold(Modifiers::CTRL);
    t.drag(&[(x2 + 20.0, below), (x2, below - 40.0), (x2, y2), (x2, y2)]);
    t.hold(Modifiers::NONE);
    let sel = crate::gui::wave::selected_blocks(t.project(), &t.doc().wave.sel);
    t.check(sel.len() == 2 && sel.contains(&(0, 0)) && sel.contains(&(0, 2)), format!("Ctrl+drag added block 3 to block 1 ({sel:?})"));
    t.finish();
}

/// Screen x of frame `f` of the timeline.
fn x_at(t: &T, f: u64) -> f32 {
    let d = t.doc();
    d.wave.area.left() + HEADER_W + ((f as f64 - d.wave.view.start) / d.wave.view.fpp) as f32
}

/// Two butted blocks (the tone cut at 3 s) and a second one moved away: the fade handles and the seam.
fn cut_tone(name: &'static str) -> (T, u64) {
    let dir = test_dir(name);
    let tone = tone_file(&dir, "cut.wav", 6.0, 44_100, false);
    let mut t = T::new(Setup { name, file: Some(tone), ..Default::default() });
    let rate = t.project().sample_rate as u64;
    let cut = edit::split_at(t.project(), &[0], 3 * rate).expect("a block to cut").project;
    t.app().doc.as_mut().unwrap().ed.apply(edit::Edit { project: cut, changes: vec![] }).unwrap();
    t.settle();
    t.frames(3);
    (t, rate)
}

/// The handles at the ends of a block's volume line are its Fade in / Fade out: a drag is one undo step, the two never pass the block,
/// moving one leaves the other, and a double-click or a middle click on a handle takes the fade off.
#[test]
fn drive_block_fade_handles() {
    use crate::gui::{theme::BLOCK_STRIP_H, wave::FADE_INSET};
    let (mut t, _) = cut_tone("fade-handles");
    let plain = fingerprint(t.project());
    let fades = |t: &T| fx(t, 0).map_or((None, None), |f| (f.mix.fade_in.map(|s| s.value), f.mix.fade_out.map(|s| s.value)));
    let y = t.doc().wave.lane_top(t.project(), 0) + 2.0 + BLOCK_STRIP_H / 2.0;
    let (b0, fpp) = (t.project().tracks[0].blocks[0].clone(), t.doc().wave.view.fpp);
    let (l, r) = (x_at(&t, b0.offset), x_at(&t, b0.end()));

    // Dragging the left handle inward sets Fade in (about the distance dragged), on this block only.
    t.drag(&[(l + FADE_INSET, y), (l + FADE_INSET + 10.0, y), (l + FADE_INSET + 60.0, y), (l + FADE_INSET + 60.0, y)]);
    let fin = fades(&t).0.unwrap_or(0);
    t.check((fin as f64 - 60.0 * fpp).abs() < 2.0 * fpp && fx(&t, 1).is_none(), format!("the left handle set Fade in to {fin} frames (60 px = {:.0})", 60.0 * fpp));
    t.check(t.project().tracks[0].blocks[0].offset == b0.offset && fingerprint(t.project()) != plain, "the block did not move, the waveform follows the fade");
    t.ctrl(Key::Z);
    t.check(fx(&t, 0).is_none() && fingerprint(t.project()) == plain, "one Ctrl+Z took the whole drag back");
    t.ctrl(Key::Y);

    // The right handle dragged past the left one stops at the block's end: both fades together never pass the block, the left one stays.
    t.drag(&[(r - FADE_INSET, y), (r - FADE_INSET - 20.0, y), (l + 4.0, y), (l + 4.0, y)]);
    let (a, b) = fades(&t);
    t.check(a == Some(fin) && b == Some(b0.len - fin), format!("Fade out stopped at the block's end less Fade in ({a:?} {b:?}, block {})", b0.len));

    // Back out: the right handle moves outward and the fade shrinks; the left fade is not touched.
    let hx = r - FADE_INSET - (b0.len - fin) as f32 / fpp as f32;
    t.drag(&[(hx, y), (hx + 20.0, y), (r - FADE_INSET - 30.0, y), (r - FADE_INSET - 30.0, y)]);
    let (a, b) = fades(&t);
    t.check(a == Some(fin) && b.is_some_and(|v| (v as f64 - 30.0 * fpp).abs() < 2.0 * fpp), format!("the right fade follows the handle ({a:?} {b:?})"));

    // A middle click on a handle takes its fade off; so does a double-click.
    t.forget_clicks();
    t.middle_click(l + FADE_INSET + fin as f32 / fpp as f32, y);
    t.settle();
    t.check(fades(&t).0.is_none() && fades(&t).1.is_some(), "a middle click on the left handle took Fade in off, Fade out stays");
    t.forget_clicks();
    let hx = r - FADE_INSET - fades(&t).1.unwrap() as f32 / fpp as f32;
    t.click(hx, y);
    t.click(hx, y);
    t.settle();
    t.check(fades(&t).1.is_none(), "a double-click on the right handle took Fade out off");
    t.finish();
}

/// A press near the seam between two touching blocks trims the block the pointer is over: left of the seam the left block's end, right of it
/// the right block's start.
#[test]
fn drive_trim_at_a_seam() {
    use crate::gui::theme::BLOCK_STRIP_H;
    let (mut t, rate) = cut_tone("trim-seam");
    let (a, b) = (t.project().tracks[0].blocks[0].clone(), t.project().tracks[0].blocks[1].clone());
    t.check(a.end() == b.offset && a.end() == 3 * rate, "two butted blocks");
    let seam = x_at(&t, b.offset);
    let y = t.doc().wave.lane_top(t.project(), 0) + 2.0 + BLOCK_STRIP_H + 30.0;
    let blocks = |t: &T| (t.project().tracks[0].blocks[0].clone(), t.project().tracks[0].blocks[1].clone());

    // (Held a frame at its last place: the first ones are in reach of the seam, that an edge sticks to.)
    t.drag(&[(seam - 2.0, y), (seam - 12.0, y), (seam - 40.0, y), (seam - 40.0, y)]);
    let (l, r) = blocks(&t);
    t.check(l.len < a.len && l.offset == a.offset && r.offset == b.offset && r.len == b.len, format!("left of the seam trimmed the left block's end ({} -> {})", a.len, l.len));
    t.ctrl(Key::Z);
    t.forget_clicks();

    t.drag(&[(seam + 2.0, y), (seam + 12.0, y), (seam + 40.0, y), (seam + 40.0, y)]);
    let (l, r) = blocks(&t);
    t.check(r.offset > b.offset && r.end() == b.end() && l.len == a.len, format!("right of the seam trimmed the right block's start ({} -> {})", b.offset, r.offset));
    t.finish();
}

/// The sound panel shows the effects of the track or of its blocks: the selected block, else the one under the
/// playhead, which stays while the pointer is on the panel. A bar is one undo step, bypass and remove work; a notes track has the same
/// over its knobs, on a line that opens.
#[test]
fn drive_panel_effects() {
    use crate::gui::{fx_rows::ctl as panel_ctl, sound_panel::ctl as sound_ctl};
    let dir = test_dir("panel-fx");
    let tone = tone_file(&dir, "panel.wav", 6.0, 44_100, false);
    let mut t = T::new(Setup { name: "panel-fx", file: Some(tone), ..Default::default() });
    t.app().settings.more_open = false;
    let rate = t.project().sample_rate as u64;
    let cut = edit::split_at(t.project(), &[0], 3 * rate).expect("a block to cut").project;
    t.app().doc.as_mut().unwrap().ed.apply(edit::Edit { project: cut, changes: vec![] }).unwrap();
    let moved = edit::move_block_to(t.project(), 0, 1, 0, 4 * rate, false).expect("moves").0;
    t.app().doc.as_mut().unwrap().ed.apply(moved).unwrap();
    t.app().doc.as_mut().unwrap().wave.sel.clear();
    t.settle();
    t.frames(3);
    let at = |t: &T, id: &str| panel_ctl(&t.a().ctx, id).unwrap_or_else(|| panic!("the panel did not draw {id}")).center();
    let press = |t: &mut T, id: &str| {
        let p = at(t, id);
        t.click(p.x, p.y);
        t.settle();
        t.frames(2);
    };
    let echo = |t: &T, i: usize| fx(t, i).and_then(|f| f.chain.get("echo").map(|s| (s.on, s.values[0])));
    t.check(sound_ctl(&t.a().ctx, "name").is_none() && sound_ctl(&t.a().ctx, "volume").is_none(), "an audio track that nothing plays: no sound, no knobs");

    // No selection: the track's side, with what runs on a track. An effect goes on it at once, a bar drag is one undo step.
    let side = |t: &mut T, i: usize| {
        let r = sound_ctl(&t.a().ctx, "fx-side").expect("the switch");
        t.click(r.left() + r.width() * (0.25 + 0.5 * i as f32), r.center().y);
        t.settle();
        t.frames(2);
    };
    let track = |t: &T| t.project().tracks[0].fx.0.iter().map(|s| (s.key.clone(), s.on, s.values.clone())).collect::<Vec<_>>();
    press(&mut t, "add");
    t.check(panel_ctl(&t.a().ctx, "chip:speed").is_none() && panel_ctl(&t.a().ctx, "chip:pump").is_some(), "Speed is for blocks, Pump for both");
    press(&mut t, "chip:echo");
    press(&mut t, "chip:eq");
    t.check(track(&t) == [("echo".into(), true, vec![50.0]), ("eq".into(), true, vec![0.0; 3])] && (0..2).all(|i| fx(&t, i).is_none()), format!("Echo and EQ went on the track, not on a block ({:?})", track(&t)));
    t.check(t.a().live.current_fx() == Some(crate::core::effects::rack::Plan::of(&t.project().tracks[0].fx)), "what is played live goes through them too");
    let k = at(&t, "bar:eq:2");
    t.drag(&[(k.x, k.y), (k.x + 20.0, k.y), (k.x + 40.0, k.y), (k.x + 40.0, k.y)]);
    t.check(track(&t)[1].2[2] > 5.0 && track(&t)[1].2[..2] == [0.0; 2], format!("High turned up ({:?})", track(&t)[1]));
    t.ctrl(Key::Z);
    t.check(track(&t)[1].2 == [0.0; 3], "one Ctrl+Z took the whole drag back");
    let n = at(&t, "name:eq");
    t.drag(&[(n.x, n.y), (n.x, n.y - 15.0), (n.x, n.y - 36.0), (n.x, n.y - 36.0)]);
    t.check(track(&t)[0].0 == "eq", "dragged over Echo");
    press(&mut t, "dot:echo");
    t.check(!track(&t)[1].1, "the dot bypasses");
    press(&mut t, "x:echo");
    press(&mut t, "x:eq");
    t.check(track(&t).is_empty(), "the crosses take them off");

    // The blocks' side. The playhead at the start: the rows are block 1's.
    side(&mut t, 1);
    if panel_ctl(&t.a().ctx, "chip:speed").is_none() {
        press(&mut t, "add");
    }
    press(&mut t, "chip:echo");
    t.check(echo(&t, 0) == Some((true, 50.0)) && echo(&t, 1).is_none(), format!("Echo went on block 1 ({:?}, {:?})", echo(&t, 0), echo(&t, 1)));
    // The playhead moves to block 2 while the pointer is on the panel: the rows stay block 1's.
    let second = t.project().tracks[0].blocks[1].offset + 10;
    t.app().doc.as_mut().unwrap().wave.playhead = second;
    t.frames(2);
    press(&mut t, "dot:echo");
    t.check(echo(&t, 0) == Some((false, 50.0)) && echo(&t, 1).is_none(), "the pointer on the panel keeps its block; the dot bypasses");
    press(&mut t, "dot:echo");

    // A selected block: its rows. A bar dragged right changes it, in one undo step.
    let (x, y) = block_at(&t, 1);
    t.click(x, y);
    press(&mut t, "chip:echo");
    t.check(echo(&t, 1) == Some((true, 50.0)), format!("the selected block got the Echo ({:?})", echo(&t, 1)));
    let k = at(&t, "bar:echo:0");
    t.drag(&[(k.x, k.y), (k.x + 20.0, k.y), (k.x + 40.0, k.y), (k.x + 40.0, k.y)]);
    t.check(echo(&t, 1).is_some_and(|e| e.1 > 55.0) && echo(&t, 0) == Some((true, 50.0)), format!("the panel's bar turned block 2's Echo ({:?})", echo(&t, 1)));
    t.ctrl(Key::Z);
    t.settle();
    t.check(echo(&t, 1) == Some((true, 50.0)), format!("one Ctrl+Z took the whole drag back ({:?})", echo(&t, 1)));
    t.frames(2);
    press(&mut t, "x:echo");
    t.check(echo(&t, 1).is_none() && echo(&t, 0).is_some(), "the cross removed it from the selected block only");

    // Two rows: dragged by its name, Echo goes under Drive. Escape puts it back; the new order is one undo step.
    press(&mut t, "chip:echo");
    press(&mut t, "chip:drive");
    let order = |t: &T| fx(t, 1).map(|f| f.chain.0.iter().map(|s| s.key.clone()).collect::<Vec<_>>()).unwrap_or_default();
    t.check(order(&t) == ["echo", "drive"], format!("the last one added is last ({:?})", order(&t)));
    let n = at(&t, "name:echo");
    t.pointer(n.x, n.y, Some(true));
    t.pointer(n.x, n.y + 15.0, None);
    t.pointer(n.x, n.y + 36.0, None);
    t.check(fx_rows::dragging(&t.a().ctx), "the row is held");
    t.tap(Key::Z, eframe::egui::Modifiers::CTRL);
    t.check(order(&t) == ["echo", "drive"], "no undo under a drag");
    t.tap(Key::Escape, eframe::egui::Modifiers::NONE);
    t.pointer(n.x, n.y + 36.0, Some(false));
    t.settle();
    t.check(order(&t) == ["echo", "drive"] && !fx_rows::dragging(&t.a().ctx), "Escape put it back");
    let sound = fingerprint(t.project());
    t.drag(&[(n.x, n.y), (n.x, n.y + 15.0), (n.x, n.y + 36.0), (n.x, n.y + 36.0)]);
    t.check(order(&t) == ["drive", "echo"] && fingerprint(t.project()) != sound, format!("dragged under Drive ({:?}), the sound follows", order(&t)));
    t.ctrl(Key::Z);
    t.check(order(&t) == ["echo", "drive"] && fingerprint(t.project()) == sound, "one Ctrl+Z gave the order and the sound back");
    press(&mut t, "x:drive");
    press(&mut t, "x:echo");

    // The strip opens on an input that plays the sound: its knobs come under the effects, and both work. Not with the microphone on Voice.
    for input in [0, 2, 3] {
        t.app().instr.input = input;
        t.app().settings.strip_open = true;
        t.frames(3);
        let row = panel_ctl(&t.a().ctx, "chip:echo").expect("the effects stay");
        t.check(sound_ctl(&t.a().ctx, "volume").is_some_and(|k| k.top() > row.bottom()), format!("{}: the sound's knobs under the effects", t.a().instr.inputs[input].name()));
    }
    let sound = |t: &T| t.project().tracks[0].instrument.sound;
    let (was, k) = (sound(&t), sound_ctl(&t.a().ctx, "volume").unwrap().center());
    t.drag(&[(k.x, k.y), (k.x, k.y + 20.0), (k.x, k.y + 40.0), (k.x, k.y + 40.0)]);
    t.check(sound(&t) != was, "a knob changes the sound");
    press(&mut t, "chip:echo");
    t.check(echo(&t, 1) == Some((true, 50.0)) && sound_ctl(&t.a().ctx, "volume").is_some(), "an effect goes on with the knobs there");
    t.app().instr.inputs[1].fake_source(std::sync::Arc::new(vec![0.0; 4800]));
    t.app().instr.input = 1;
    t.frames(3);
    t.check(panel_ctl(&t.a().ctx, "dot:echo").is_some() && sound_ctl(&t.a().ctx, "volume").is_none(), "Microphone on Voice: the effects only");
    t.app().settings.voice_notes = true;
    t.frames(3);
    t.check(sound_ctl(&t.a().ctx, "volume").is_some(), "Microphone on Notes: it plays the sound, the knobs are there");

    // A track of notes keeps its knobs.
    let mut p = t.project().clone();
    let note = crate::core::instrument::Note { start: 0, len: 4000, key: 60, velocity: 100, bend: Default::default() };
    let block = crate::core::instrument::render::test_block(p.sample_rate, p.channels, 0, 8_000, vec![note], Default::default());
    p.tracks.push(crate::core::model::Track::new("Notes", vec![block]));
    let id = p.tracks[1].id;
    t.app().doc.as_mut().unwrap().ed.apply(edit::Edit { project: p, changes: vec![] }).unwrap();
    t.app().doc.as_mut().unwrap().wave.track = id;
    t.settle();
    t.frames(3);
    t.check(sound_ctl(&t.a().ctx, "volume").is_some(), "a track of notes shows its knobs");
    // Its effects are one line under the knobs, that opens, without what the sound has knobs for.
    let line = sound_ctl(&t.a().ctx, "fx-line").expect("the line");
    t.check((line.height() - 24.0).abs() < 0.5 && !t.a().instr.fx_open, "one line, shut");
    let knob = sound_ctl(&t.a().ctx, "volume").unwrap().top();
    t.click(line.center().x, line.center().y);
    press(&mut t, "add");
    t.check(line.top() > knob, "the line is under the knobs");
    press(&mut t, "chip:compressor");
    t.check(t.project().tracks[1].fx.get("compressor").is_some(), "Compressor on the notes' track");
    // C3: its block's side too: an echo on the block of notes, which stays notes.
    side(&mut t, 1);
    press(&mut t, "add");
    press(&mut t, "chip:echo");
    let b = &t.project().tracks[1].blocks[0];
    t.check(b.notes().is_some() && b.fx.as_ref().is_some_and(|f| f.chain.get("echo").is_some()) && t.project().tracks[1].fx.get("echo").is_none(), "Echo on the block of notes only");
    // Blocks of both tracks selected: one list for all.
    t.ctrl(Key::A);
    press(&mut t, "chip:drive");
    t.check(t.project().tracks.iter().flat_map(|t| &t.blocks).all(|b| b.fx.as_ref().is_some_and(|f| f.chain.get("drive").is_some())), "Drive on every selected block, on both tracks");
    t.finish();
}

/// To sound and To notes: in the bubble of one block and of several; one undo step each.
#[test]
fn drive_notes_to_sound_and_back() {
    use crate::core::instrument::{render::test_block, Note, Sound};
    let dir = test_dir("to-sound");
    let tone = tone_file(&dir, "tone.wav", 8.0, 48_000, false);
    let mut t = T::new(Setup { name: "to-sound", file: Some(tone), ..Default::default() });
    let mut p = t.project().clone();
    let (rate, ch, sound) = (p.sample_rate, p.channels, Sound::default());
    let sec = rate as u64;
    let notes = |k| vec![Note { start: 0, len: sec / 2, key: k, velocity: 100, bend: Default::default() }];
    p.tracks[0].instrument.sound = sound;
    p.tracks[0].blocks = vec![test_block(rate, ch, 0, 2 * sec, notes(60), sound), test_block(rate, ch, 3 * sec, 2 * sec, notes(64), sound)];
    t.app().doc.as_mut().unwrap().ed.apply(edit::Edit { project: p, changes: vec![] }).unwrap();
    t.settle();
    t.frames(3);
    let kinds = |t: &T| t.project().tracks[0].blocks.iter().map(|b| b.frozen().is_some()).collect::<Vec<_>>();
    let shown = |t: &T, id: &str| ctl(&t.a().ctx, id).is_some();
    let knobs = |t: &T| crate::gui::sound_panel::ctl(&t.a().ctx, "volume").is_some();

    let (x, y) = block_at(&t, 0);
    t.right_click(x, y);
    t.check(shown(&t, "act:to-sound") && !shown(&t, "act:to-notes"), "a block of notes offers To sound only");
    click_on(&mut t, "act:to-sound");
    t.settle();
    t.check(kinds(&t) == [true, false] && !open(&t), "the block is sound, the other one still notes, the bubble closed");
    t.right_click(x, y);
    t.check(shown(&t, "act:to-notes") && !shown(&t, "act:to-sound"), "a block made sound offers To notes only");
    click_on(&mut t, "act:to-notes");
    t.settle();
    t.check(kinds(&t) == [false, false], "the notes are back");
    t.ctrl(Key::Z);
    t.settle();
    t.check(kinds(&t) == [true, false], "Ctrl+Z: sound again");

    // Several blocks: one of each, both lines; each does its own.
    t.press(Key::Escape);
    t.ctrl(Key::A);
    t.frames(2);
    t.right_click(x, y);
    t.check(t.doc().wave.bubble.as_ref().is_some_and(|b| b.is_many()), "the bubble is for both");
    t.check(shown(&t, "act:to-notes") && shown(&t, "act:to-sound"), "one of each: both are offered");
    click_on(&mut t, "act:to-sound");
    t.settle();
    t.frames(2);
    t.check(kinds(&t) == [true, true] && !knobs(&t), format!("{:?} {} both are sound: a track of audio, no instrument in the panel", kinds(&t), knobs(&t)));
    t.ctrl(Key::Z);
    t.settle();
    t.frames(2);
    t.check(kinds(&t) == [true, false] && knobs(&t), "one undo step, and the instrument is back");
    t.finish();
}

/// The bars of the list: one start and one end for all of them, the dot, the name and the cross on one line.
/// Rows of different heights are dragged where the pointer says, never by a bar. In a low window the wheel over a bar turns it and
/// the list stays; elsewhere it scrolls.
#[test]
fn drive_effect_bars() {
    use crate::gui::fx_rows::ctl as panel_ctl;
    let dir = test_dir("bars");
    let tone = tone_file(&dir, "bars.wav", 6.0, 44_100, false);
    let mut t = T::new(Setup { name: "bars", file: Some(tone), ..Default::default() });
    let set = |c: &mut crate::core::effects::chain::Chain| [("eq", vec![0.0; 3]), ("echo", vec![50.0]), ("pump", vec![60.0, 120.0]), ("drive", vec![40.0]), ("mono", vec![])].into_iter().for_each(|(k, v)| c.set(k, v));
    let e = edit::set_fx(t.project(), &[(0, 0)], |f| set(&mut f.chain)).expect("effects");
    t.app().doc.as_mut().unwrap().ed.apply(e).unwrap();
    t.settle();
    let (x, y) = block_at(&t, 0);
    t.click(x, y);
    t.frames(3);
    let keys = ["eq", "echo", "pump", "drive", "mono"];
    let bars = ["bar:eq:0", "bar:eq:1", "bar:eq:2", "bar:echo:0", "bar:pump:0", "bar:drive:0"];
    let order = |t: &T| fx(t, 0).map(|f| f.chain.0.iter().map(|s| s.key.clone()).collect::<Vec<_>>()).unwrap_or_default();
    let value = |t: &T, key: &str, i: usize| fx(t, 0).unwrap().chain.get(key).unwrap().values[i];

    let aligned = |t: &T, at: &dyn Fn(&str) -> eframe::egui::Rect, place: &str| {
        let spans: Vec<_> = bars.iter().map(|b| at(b).x_range()).collect();
        t.check(spans.iter().all(|s| *s == spans[0]) && spans[0].span() > 120.0, format!("{place}: every bar has the same start and end ({:?})", spans[0]));
        t.check(keys.iter().all(|k| [format!("name:{k}"), format!("x:{k}")].iter().all(|o| at(o).center().y == at(&format!("dot:{k}")).center().y)), format!("{place}: dot, name and cross on one line"));
        t.check((at("dot:eq").center().x - 4.5 - at("add").left() - (at("add").right() - at("x:eq").center().x - 3.5)).abs() < 0.01, format!("{place}: the same margin left and right"));
    };
    let ctx = t.a().ctx.clone();
    aligned(&t, &|id| panel_ctl(&ctx, id).unwrap_or_else(|| panic!("the panel did not draw {id}")), "panel");

    // Echo (a bar) up over EQ (three): it has to pass the middle of that tall row. Then EQ down over Echo and Pump, and Convert to mono (no bar) up over Drive.
    let at = |t: &T, id: &str| panel_ctl(&t.a().ctx, id).unwrap().center();
    let pull = |t: &mut T, id: &str, dy: f32| {
        let p = at(t, id);
        t.drag(&[(p.x, p.y), (p.x, p.y + dy / 2.0), (p.x, p.y + dy), (p.x, p.y + dy)]);
        t.frames(2);
    };
    pull(&mut t, "name:echo", -40.0);
    t.check(order(&t) == keys, format!("not past the middle of EQ: nothing moved ({:?})", order(&t)));
    pull(&mut t, "name:echo", -56.0);
    t.check(order(&t) == ["echo", "eq", "pump", "drive", "mono"], format!("past it: over EQ ({:?})", order(&t)));
    t.ctrl(Key::Z);
    t.frames(2);
    pull(&mut t, "name:eq", 96.0);
    t.check(order(&t) == ["echo", "pump", "eq", "drive", "mono"], format!("EQ went under Echo and Pump ({:?})", order(&t)));
    t.ctrl(Key::Z);
    t.frames(2);
    pull(&mut t, "name:mono", -30.0);
    t.check(order(&t) == ["eq", "echo", "pump", "mono", "drive"], format!("Convert to mono went over Drive ({:?})", order(&t)));
    t.ctrl(Key::Z);
    t.check(order(&t) == keys, "one Ctrl+Z each");
    t.frames(2);

    // A drag on a bar: the value goes under the pointer in one undo step, and the order stays however far down the pointer goes.
    let before = fingerprint(t.project());
    let r = panel_ctl(&t.a().ctx, "bar:eq:1").unwrap();
    let to = r.left() + r.width() * 0.75;
    t.drag(&[(r.center().x, r.center().y), (to - 9.0, r.center().y + 60.0), (to, r.center().y + 120.0), (to, r.center().y + 120.0)]);
    t.check((value(&t, "eq", 1) - 9.0).abs() < 0.2 && order(&t) == keys, format!("Mid is under the pointer ({:.1} dB), nothing was moved", value(&t, "eq", 1)));
    t.ctrl(Key::Z);
    t.settle();
    t.check(value(&t, "eq", 1) == 0.0 && fingerprint(t.project()) == before, "one Ctrl+Z took the whole drag back");

    // A click does the same, like on a track's volume; a double-click still gives the default.
    t.click(to, r.center().y);
    t.settle();
    t.check((value(&t, "eq", 1) - 9.0).abs() < 0.2, format!("a click puts Mid under the pointer ({:.1} dB)", value(&t, "eq", 1)));
    t.ctrl(Key::Z);
    t.settle();
    t.check(value(&t, "eq", 1) == 0.0 && fingerprint(t.project()) == before, "in one undo step");
    t.frames(40);
    t.click(to, r.center().y);
    t.click(to, r.center().y);
    t.settle();
    t.check(value(&t, "eq", 1) == 0.0, format!("a double-click: the default ({:.1} dB)", value(&t, "eq", 1)));

    // A low window: the wheel turns a bar without scrolling, and scrolls to "+ Effect" from a name.
    t.h.set_size(eframe::egui::vec2(1280.0, 440.0));
    t.frames(4);
    let (k, name) = (row(&t, "bar:echo:0"), row(&t, "name:eq"));
    for _ in 0..3 {
        t.wheel(k.x, k.y, -1.0, eframe::egui::Modifiers::NONE);
    }
    t.frames(10);
    t.check(value(&t, "echo", 0) == 47.0 && row(&t, "bar:echo:0") == k, format!("three notches turned Echo ({:.0}), the list did not scroll", value(&t, "echo", 0)));
    let panel = t.a().instr.panel;
    t.check(!panel.contains(row(&t, "add")), "+ Effect is further down");
    for _ in 0..12 {
        t.wheel(name.x, name.y, -3.0, eframe::egui::Modifiers::NONE);
    }
    t.frames(30);
    t.check(panel.contains(row(&t, "add")), "the wheel brings it in the window");
    t.finish();
}

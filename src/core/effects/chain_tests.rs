//! Block effects: every step, the geometry of a cache, how a block moves onto a new cache, and how cuts treat effects.

use super::{
    chain::{self, FxKey, Geo, Step, ORDER, TAIL_CAP_SECS},
    find, Timing,
};
use crate::core::{
    edit,
    instrument::{render as notes_render, Note, Sound},
    model::{Block, Project, Source, SourceInfo, Track},
    render::render as mix,
    task::TaskCtl,
};
use std::sync::Arc;

const RATE: u32 = 48_000;

pub(crate) fn sine(n: usize) -> Arc<Source> {
    let d: Vec<f32> = (0..n).map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / RATE as f32).sin() * 0.6).collect();
    Arc::new(Source::new(RATE, vec![d], SourceInfo { name: "sine".into(), ..Default::default() }))
}

/// A one-block project over `src`.
pub(crate) fn project(src: &Arc<Source>) -> Project {
    Project::from_source(src.clone())
}

/// `p` with `steps` on every block of track 0, rendered.
pub(crate) fn with_fx(p: &Project, steps: &[(&str, Vec<f32>)]) -> Project {
    let picks: Vec<_> = (0..p.tracks[0].blocks.len()).map(|i| (0, i)).collect();
    let mut p = edit::set_fx(p, &picks, |f| steps.iter().for_each(|(k, v)| f.chain.set(k, v.clone()))).expect("something changes").project;
    settle(&mut p);
    p
}

pub(crate) fn settle(p: &mut Project) {
    crate::core::instrument::render::refresh(p, &TaskCtl::default()).unwrap();
}

fn key(dry: &Source, steps: &[(&str, Vec<f32>)]) -> FxKey {
    let mut c = chain::Chain::default();
    steps.iter().for_each(|(k, v)| c.set(k, v.clone()));
    FxKey { dry_id: dry.id, dry_start: 0, dry_len: dry.len(), chain: c.active(), voice: None }
}

fn bounds(key: &str) -> (Vec<f32>, Vec<f32>) {
    let e = find(key).unwrap();
    (e.params().iter().map(|p| p.min).collect(), e.params().iter().map(|p| p.max).collect())
}

#[test]
fn every_step_at_min_and_max_is_finite_and_the_length_is_what_its_timing_says() {
    let note_dry = {
        let sound = Sound::default();
        let n = vec![Note { start: 0, len: 12_000, key: 60, velocity: 100, bend: Default::default() }, Note { start: 20_000, len: 12_000, key: 67, velocity: 100, bend: Default::default() }];
        let mut b = notes_render::test_block(RATE, 1, 0, 48_000, n, sound);
        b.start = 0;
        b.source
    };
    let sine = sine(48_000);
    for dry in [sine, note_dry] {
        let len = 48_000;
        for k in ORDER.into_iter().filter(|k| *k != chain::CLICKS) {
            let e = find(k).unwrap();
            let (lo, hi) = bounds(k);
            for values in [lo, hi] {
                let key = FxKey { dry_id: dry.id, dry_start: 0, dry_len: len, chain: vec![Step::new(k, values.clone())], voice: None };
                let out = chain::render(&dry, &key, &TaskCtl::default()).unwrap();
                assert!(out.data[0].iter().all(|x| x.is_finite()), "{k} {values:?} stays finite");
                assert_eq!(out.fx_key.as_ref(), Some(&key));
                let n = out.len();
                match e.timing() {
                    Timing::Same => assert_eq!(n, len, "{k} keeps the length"),
                    Timing::Stretch => assert_eq!(n, chain::body_len(len, values[0] as f64), "{k} {values:?}"),
                    Timing::Tail => assert!(n >= len && n <= len + RATE as u64 * TAIL_CAP_SECS, "{k} adds a tail up to the cap: {n}"),
                }
            }
        }
    }
}

#[test]
fn a_chain_renders_the_same_samples_twice_and_echo_adds_a_tail() {
    let dry = sine(24_000);
    let k = key(&dry, &[("speed", vec![1.25]), ("pitch", vec![3.0]), ("filter", vec![3000.0]), ("drive", vec![30.0]), ("echo", vec![60.0]), ("reverb", vec![40.0]), ("normalize", vec![-3.0])]);
    let a = chain::render(&dry, &k, &TaskCtl::default()).unwrap();
    let b = chain::render(&dry, &k, &TaskCtl::default()).unwrap();
    assert_eq!(a.data, b.data, "same key, same samples");
    let g = Geo::of(&k, a.len());
    assert_eq!(g.body, chain::body_len(24_000, 1.25));
    assert!(g.tail() > RATE as u64 / 4, "an echo and a reverb ring on after the sound: {}", g.tail());
    assert!(a.data[0][g.body as usize..].iter().any(|x| x.abs() > 0.001));
    assert!(a.data[0].iter().fold(0.0f32, |m, x| m.max(x.abs())) <= 1.0, "normalize runs on the whole of it");
}

#[test]
fn the_dry_range_is_what_is_rendered() {
    let dry = sine(48_000);
    let mut k = key(&dry, &[("filter", vec![1000.0])]);
    k.dry_start = 10_000;
    k.dry_len = 5000;
    assert_eq!(chain::render(&dry, &k, &TaskCtl::default()).unwrap().len(), 5000);
}

#[test]
fn positions_go_to_the_dry_and_back_with_speed_and_reverse() {
    let dry = sine(40_000);
    for steps in [vec![("speed", vec![0.5])], vec![("speed", vec![1.25]), ("reverse", vec![])], vec![("reverse", vec![])], vec![("speed", vec![2.0]), ("echo", vec![50.0])]] {
        let k = key(&dry, &steps);
        let out = chain::render(&dry, &k, &TaskCtl::default()).unwrap();
        let g = Geo::of(&k, out.len());
        for x in [0, 1, 777, g.body / 2, g.body - 1, g.body] {
            let back = g.from_dry(g.to_dry(x));
            assert!(back.abs_diff(x) <= (g.speed.max(1.0 / g.speed).ceil() as u64), "{steps:?}: {x} -> {back}");
        }
        assert_eq!(g.to_dry(0), if g.reverse { 40_000 } else { 0 });
    }
}

/// The block of a one-block project, after `f`.
fn grown(src: &Arc<Source>, steps: &[(&str, Vec<f32>)]) -> Project {
    with_fx(&project(src), steps)
}

#[test]
fn adding_an_echo_grows_the_block_into_free_space_and_removing_it_gives_the_length_back() {
    let src = sine(24_000);
    let p = grown(&src, &[("echo", vec![60.0])]);
    let b = &p.tracks[0].blocks[0];
    assert!(b.len > 24_000, "the tail is part of the block: {}", b.len);
    assert_eq!(b.start + b.len, b.source.len(), "all of it shown");
    assert!(b.fx.is_some() && b.source.fx_key.is_some());
    // Take it off: the block is the plain audio again.
    let mut q = edit::set_fx(&p, &[(0, 0)], |f| f.chain.remove("echo")).unwrap().project;
    settle(&mut q);
    let b = &q.tracks[0].blocks[0];
    assert_eq!((b.len, b.start, b.fx.is_none()), (24_000, 0, true));
    assert!(Arc::ptr_eq(&b.source, &src), "back on its own audio");
}

#[test]
fn a_tail_stops_at_the_next_block_and_a_trimmed_tail_stays_trimmed() {
    let src = sine(24_000);
    let mut p = project(&src);
    p.tracks[0].blocks.push(Block { offset: 26_000, source: src.clone(), start: 0, len: 1000, fx: None, name: None });
    let picks = [(0, 0)];
    let mut q = edit::set_fx(&p, &picks, |f| f.chain.set("echo", vec![60.0])).unwrap().project;
    settle(&mut q);
    assert_eq!(q.tracks[0].blocks[0].len, 26_000, "it stops where the next block starts");
    // Trim the tail to 1000 frames, change the amount: still 1000 past the sound.
    let mut r = edit::trim_block(&q, 0, 0, false, 25_000).unwrap().project;
    r = edit::set_fx(&r, &picks, |f| f.chain.set("echo", vec![30.0])).unwrap().project;
    settle(&mut r);
    assert_eq!(r.tracks[0].blocks[0].len, 25_000, "a trimmed tail stays trimmed");
    // The neighbour leaves: the tail does not grow back by itself, dragging the edge shows it again.
    let mut away = r.clone();
    away.tracks[0].blocks.pop();
    assert_eq!(away.tracks[0].blocks[0].len, 25_000);
    let more = edit::trim_block(&away, 0, 0, false, 200_000).unwrap().project;
    assert_eq!(more.tracks[0].blocks[0].start + more.tracks[0].blocks[0].len, more.tracks[0].blocks[0].source.len(), "the cache kept the whole tail");
}

#[test]
fn speed_changes_the_length_of_the_block_and_slow_speed_is_clipped_by_the_next_block() {
    let src = sine(24_000);
    let fast = grown(&src, &[("speed", vec![2.0])]);
    assert_eq!(fast.tracks[0].blocks[0].len, 12_000);
    let mut p = project(&src);
    p.tracks[0].blocks.push(Block { offset: 30_000, source: src.clone(), start: 0, len: 100, fx: None, name: None });
    let mut slow = edit::set_fx(&p, &[(0, 0)], |f| f.chain.set("speed", vec![0.5])).unwrap().project;
    settle(&mut slow);
    assert_eq!(slow.tracks[0].blocks[0].len, 30_000, "48000 frames of slow sound, 30000 of room");
}

#[test]
fn a_cut_shares_the_cache_and_the_pieces_keep_their_fades_on_their_own_side() {
    let src = sine(24_000);
    let mut p = with_fx(&project(&src), &[("filter", vec![2000.0])]);
    p = edit::set_fx(&p, &[(0, 0)], |f| {
        f.mix.fade_in = Some(chain::MixStep { value: 4800, on: true });
        f.mix.fade_out = Some(chain::MixStep { value: 4800, on: true });
    })
    .unwrap()
    .project;
    let cut = edit::split_at(&p, &[0], 12_000).unwrap().project;
    let (l, r) = (&cut.tracks[0].blocks[0], &cut.tracks[0].blocks[1]);
    assert!(Arc::ptr_eq(&l.source, &r.source), "one cache");
    assert_eq!((l.fx.as_ref().unwrap().mix.fade_in.is_some(), l.fx.as_ref().unwrap().mix.fade_out.is_some()), (true, false));
    assert_eq!((r.fx.as_ref().unwrap().mix.fade_in.is_some(), r.fx.as_ref().unwrap().mix.fade_out.is_some()), (false, true));
    // Touching pieces of one block merge back, with both fades.
    let mut whole = cut.clone();
    edit::join(&mut whole.tracks[0], 12_000);
    assert_eq!(whole.tracks[0].blocks.len(), 1);
    let m = &whole.tracks[0].blocks[0].fx.as_ref().unwrap().mix;
    assert!(m.fade_in.is_some() && m.fade_out.is_some());
    // Two pieces with different chains stay two.
    let mut other = edit::set_fx(&cut, &[(0, 1)], |f| f.chain.set("drive", vec![50.0])).unwrap().project;
    edit::join(&mut other.tracks[0], 12_000);
    assert_eq!(other.tracks[0].blocks.len(), 2, "a chain is never lost to a merge");
    // Both pieces of a block with the same chain render once.
    let mut q = cut.clone();
    let k = |p: &Project, i: usize| p.tracks[0].blocks[i].fx.as_ref().unwrap().key(None);
    assert_eq!(k(&q, 0), k(&q, 1));
    q = edit::set_fx(&q, &[(0, 0), (0, 1)], |f| f.chain.set("echo", vec![40.0])).unwrap().project;
    settle(&mut q);
    assert!(Arc::ptr_eq(&q.tracks[0].blocks[0].source, &q.tracks[0].blocks[1].source), "one render for the two pieces");
}

#[test]
fn a_block_moved_to_another_track_keeps_its_effects() {
    let src = sine(24_000);
    let mut p = with_fx(&project(&src), &[("filter", vec![2000.0])]);
    p = edit::set_fx(&p, &[(0, 0)], |f| {
        f.mix.fade_in = Some(chain::MixStep { value: 100, on: true });
        f.mix.fade_out = Some(chain::MixStep { value: 100, on: true });
    })
    .unwrap()
    .project;
    p.tracks.push(crate::core::model::Track::new("B", vec![Block { offset: 0, source: src.clone(), start: 0, len: 24_000, fx: None, name: None }]));
    let moved = edit::move_block_to(&Project { tracks: vec![p.tracks[1].clone(), p.tracks[0].clone()], ..p.clone() }, 1, 0, 0, 30_000, false).unwrap().0.project;
    assert!(moved.tracks[0].blocks[1].fx.is_some());
}

#[test]
fn a_higher_rate_paste_makes_the_effects_again_on_converted_audio() {
    let src = sine(24_000);
    let p = with_fx(&project(&src), &[("speed", vec![2.0])]);
    let hi = Arc::new(Source::new(96_000, vec![vec![0.1; 1000]], SourceInfo::default()));
    let e = edit::insert(&p, 0, p.tracks[0].len(), &edit::Clip::from_source(hi), &TaskCtl::default()).unwrap();
    let mut q = e.project;
    assert_eq!(q.sample_rate, 96_000);
    let b = &q.tracks[0].blocks[0];
    assert_eq!(b.source.rate, 96_000);
    assert!(!b.source.is_loaded() && b.source.fx_key.is_some(), "a cache is never converted: it is empty until the effects are made again");
    assert_eq!(b.len, 24_000, "it keeps its place");
    settle(&mut q);
    let b = &q.tracks[0].blocks[0];
    assert!(b.source.fx_key.is_some());
    assert_eq!(b.len, 24_000, "twice as fast at twice the rate: not four times");
}

#[test]
fn a_destructive_effect_bakes_the_block_effects() {
    let src = sine(24_000);
    let mut p = with_fx(&project(&src), &[("drive", vec![50.0])]);
    p = edit::set_fx(&p, &[(0, 0)], |f| f.mix.volume_db = Some(chain::MixStep { value: -6.0, on: true })).unwrap().project;
    let before = mix(&p, 0..p.len());
    let baked = super::apply_with(p, 0, 0..24_000, false, &TaskCtl::default(), |_, _, _| Ok(())).unwrap().project;
    assert!(baked.tracks[0].blocks.iter().all(|b| b.fx.is_none()), "nothing left to render");
    let after = mix(&baked, 0..baked.len());
    let worst = before[0].iter().zip(&after[0]).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
    assert!(worst < 1e-6, "it sounds the same: {worst}");
}

#[test]
fn a_volume_gain_and_fades_follow_the_block_edges() {
    let dc = Arc::new(Source::new(RATE, vec![vec![0.5; 10_000]], SourceInfo::default()));
    let mut p = project(&dc);
    p = edit::set_fx(&p, &[(0, 0)], |f| {
        f.mix.volume_db = Some(chain::MixStep { value: 20.0 * 0.5f32.log10(), on: true });
        f.mix.fade_in = Some(chain::MixStep { value: 1000, on: true });
        f.mix.fade_out = Some(chain::MixStep { value: 1000, on: true });
    })
    .unwrap()
    .project;
    let out = mix(&p, 0..p.len());
    assert!((out[0][5000] - 0.25).abs() < 1e-5, "half the volume: {}", out[0][5000]);
    assert!(out[0][0] < 0.001 && out[0][9999] < 0.001, "silent at the edges");
    assert!((out[0][500] - 0.125).abs() < 0.01, "half way up the fade");
    // A bypassed fade is not heard.
    let off = edit::set_fx(&p, &[(0, 0)], |f| f.mix.fade_in.as_mut().unwrap().on = false).unwrap().project;
    assert!((mix(&off, 0..off.len())[0][0] - 0.25).abs() < 1e-5);
    // The fade follows a trim.
    let t = edit::trim_block(&p, 0, 0, true, 3000).unwrap().project;
    let out = mix(&t, 0..t.len());
    assert!(out[0][3000] < 0.001 && (out[0][3500] - 0.125).abs() < 0.01, "the fade in starts at the new edge");
}

#[test]
fn a_block_that_ends_on_a_gap_with_audio_behind_it_does_not_click() {
    let dc = Arc::new(Source::new(RATE, vec![vec![0.5; 10_000]], SourceInfo::default()));
    let mut p = project(&dc);
    p.tracks[0].blocks[0].len = 5000; // the source goes on past the end
    p = edit::set_fx(&p, &[(0, 0)], |f| f.mix.volume_db = Some(chain::MixStep { value: 0.0, on: true })).unwrap().project;
    let out = mix(&p, 0..8000);
    let step = out[0].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
    assert!(step < 0.05, "a short fade instead of a jump: {step}");
    assert_eq!(out[0][2000], 0.5);
}

#[test]
fn a_split_block_with_one_cache_sounds_like_the_whole_and_a_cache_is_a_sample_by_its_own_copy() {
    let src = sine(24_000);
    let p = with_fx(&project(&src), &[("filter", vec![1500.0]), ("echo", vec![50.0])]);
    let whole = mix(&p, 0..p.len());
    let cut = edit::split_at(&p, &[0], 10_000).unwrap().project;
    let after = mix(&cut, 0..cut.len());
    assert_eq!(after[0].len(), whole[0].len());
    assert!(after[0].iter().zip(&whole[0]).all(|(a, b)| (a - b).abs() < 1e-6), "the cut is transparent: both pieces read one cache");
    // "Use as sound": a cache has no file and no raw copy of its own: its stretch is written.
    let dir = crate::core::session::tests::dir("fx-sample");
    let b = &p.tracks[0].blocks[0];
    let r = crate::core::session::sample_ref(&b.source, 100, 2000, &dir, &TaskCtl::default()).unwrap();
    assert_eq!((r.start, r.end), (0, 1900));
    assert!(r.path.is_file() && r.path.starts_with(&dir));
    crate::core::session::clear(&dir);
}

/// V11: two takes of a track are tuned to one key, the one all of them make together, though the short one alone would guess another.
#[test]
fn the_takes_of_a_track_share_one_key() {
    use crate::core::effects::{psola::Pitch, vocoder::tests::{vowel, A}, VoiceSet};
    let take = |keys: &[i32], secs: f32| {
        let x = keys.iter().flat_map(|k| vowel(secs, 0.3, A, |_| 440.0 * ((*k - 69) as f32 / 12.0).exp2())).collect();
        Arc::new(Source::new(48_000, vec![x], SourceInfo::default()))
    };
    // C major, then a short phrase of three of its notes that also fits other keys.
    let (long, short) = (take(&[60, 62, 64, 65, 67, 69, 71, 72, 67, 64, 60], 0.4), take(&[62, 69, 66], 0.2));
    let alone = |s: &Source| Pitch::analyse(&s.data[0], 48_000, &TaskCtl::default()).unwrap().tonic();
    assert_eq!(alone(&long), 0);
    assert_ne!(alone(&short), 0);
    let mut t = Track::new("Voice", vec![
        Block { offset: 0, start: 0, len: long.len(), source: long.clone(), fx: None, name: None },
        Block { offset: long.len(), start: 0, len: short.len(), source: short.clone(), fx: None, name: None },
    ]);
    t.voice = Some(VoiceSet::natural());
    let mut p = Project { sample_rate: 48_000, channels: 1, tracks: vec![t], ..Default::default() };
    settle(&mut p);
    assert_eq!(crate::core::instrument::render::tonic(&p.tracks[0]), Some(0));
    for b in &p.tracks[0].blocks {
        assert_eq!(b.source.fx_key.as_ref().unwrap().voice.as_ref().unwrap().set.tonic, Some(0));
    }
    assert!(!crate::core::instrument::render::pending(&p), "and nothing is left to make again");
}

#[test]
fn bubble_settings_add_set_bypass_and_remove() {
    let src = sine(24_000);
    let mut fx = chain::BlockFx { chain: chain::Chain::default(), mix: chain::Mix::default(), dry: src, dry_start: 0, dry_len: 24_000 };
    for k in ["amplify", "fade-in", "echo", "filter"] {
        chain::add_default(&mut fx, k, 48_000);
    }
    chain::set_value(&mut fx, "amplify", 0, -6.0, 48_000);
    chain::set_value(&mut fx, "fade-in", 0, 0.25, 48_000);
    chain::set_value(&mut fx, "echo", 0, 80.0, 48_000);
    chain::set_value(&mut fx, "reverb", 0, 80.0, 48_000); // not on the block: nothing happens
    assert_eq!(fx.mix.volume_db.unwrap().value, -6.0);
    assert_eq!(fx.mix.fade_in.unwrap().value, 12_000);
    assert_eq!(fx.chain.get("echo").unwrap().values, [80.0]);
    assert!(fx.chain.get("reverb").is_none());
    // The last one added runs last, but for the clean-up (first) and what finishes the sound.
    let keys = |c: &chain::Chain| c.0.iter().map(|s| s.key.clone()).collect::<Vec<_>>();
    assert_eq!(keys(&fx.chain), ["echo", "filter"]);
    let mut c = fx.chain.clone();
    for k in ["normalize", "denoise", "drive"] {
        c.set(k, vec![]);
    }
    c.add_clicks([(5, 9)]);
    assert_eq!(keys(&c), [chain::CLICKS, "denoise", "echo", "filter", "drive", "normalize"]);
    c.arrange(&["drive", chain::CLICKS, "echo", "normalize", "filter", "denoise"]);
    assert_eq!(keys(&c), [chain::CLICKS, "drive", "echo", "normalize", "filter", "denoise"]);
    for k in ["amplify", "echo"] {
        chain::toggle(&mut fx, k);
    }
    assert!(!fx.mix.volume_db.unwrap().on && !fx.chain.get("echo").unwrap().on);
    assert_eq!(fx.chain.active().len(), 1, "a bypassed step is not rendered");
    chain::toggle(&mut fx, "echo");
    for k in ["amplify", "fade-in", "echo", "filter"] {
        chain::remove(&mut fx, k);
    }
    assert!(fx.is_empty());
}

/// D2: a piece that shows only the ringing tail has nothing left once the effect goes: it goes too, instead of a block past its audio.
#[test]
fn a_tail_piece_goes_away_with_its_effect() {
    for name in ["echo", "reverb"] {
        for bypass in [false, true] {
            let d = crate::core::effects::defaults(find(name).unwrap());
            let p = with_fx(&project(&sine(48_000)), &[(name, d)]);
            assert!(p.len() > 60_000);
            let cut = edit::split_at(&p, &[0], 55_000).unwrap().project;
            let mut q = edit::set_fx(&cut, &[(0, 1)], |f| if bypass { f.chain.0[0].on = false } else { f.chain.remove(name) }).unwrap().project;
            settle(&mut q);
            assert!(q.tracks[0].blocks.iter().all(|b| b.start + b.len <= b.source.len()), "{name}: a block past its audio");
            assert_eq!(q.tracks[0].blocks.len(), 1);
            mix(&q, 0..q.len());
        }
    }
}

/// A piece that starts inside the tail stays as far into it when an effect changes: the echoes do not start over.
#[test]
fn a_tail_piece_stays_where_it_is_in_the_tail() {
    let p = with_fx(&project(&sine(48_000)), &[("echo", vec![60.0])]);
    let cut = edit::split_at(&p, &[0], 60_000).unwrap().project;
    let mut q = edit::set_fx(&cut, &[(0, 1)], |f| f.chain.set("drive", vec![30.0])).unwrap().project;
    settle(&mut q);
    let [was, now] = [&cut, &q].map(|p| p.tracks[0].blocks[1].clone());
    assert_eq!((now.offset, now.start, now.start + now.len), (was.offset, was.start, now.source.len()), "to the end of the new tail");
    // Trimmed at its end too.
    let mut short = cut.clone();
    short.tracks[0].blocks[1].len = 2000;
    let mut q = edit::set_fx(&short, &[(0, 1)], |f| f.chain.set("drive", vec![30.0])).unwrap().project;
    settle(&mut q);
    assert_eq!((q.tracks[0].blocks[1].start, q.tracks[0].blocks[1].len), (was.start, 2000));
}

/// D13: effects that can't be made (no memory for them) leave their block as it is; the others get theirs, and the message says which one.
#[test]
fn one_impossible_effect_does_not_stop_the_others() {
    let mut p = edit::duplicate_track(&project(&sine(4800)), 0).project;
    p = edit::set_fx(&p, &[(0, 0), (1, 0)], |f| f.chain.set("echo", crate::core::effects::defaults(find("echo").unwrap()))).unwrap().project;
    let huge = p.tracks[0].blocks[0].fx.as_mut().map(Arc::make_mut).unwrap();
    huge.dry_len = 1 << 45;
    let said = crate::core::instrument::render::refresh(&mut p, &TaskCtl::default()).unwrap();
    assert!(said.is_some_and(|m| m.contains("sine") && m.contains("Too long")));
    assert!(p.tracks[0].blocks[0].source.fx_key.is_none() && p.tracks[1].blocks[0].source.fx_key.is_some());
}

/// The pitch of the middle of `x`, in Hz.
fn hz(x: &[f32]) -> f32 {
    let x = &x[48_000..96_000];
    let r = |lag: usize| x[lag..].iter().zip(x).map(|(a, b)| a * b).sum::<f32>();
    RATE as f32 / (100..400).max_by(|a, b| r(*a).total_cmp(&r(*b))).unwrap() as f32
}

/// E1: Convert to mono wrote the styled voice as the new audio, then the track's voice styled it a second time.
#[test]
fn mono_and_click_repair_keep_the_voice_the_effects_and_come_off_again() {
    use super::VoiceSet;
    use crate::core::detect;
    let ctl = TaskCtl::default();
    let tone = |a: f32| {
        let mut x: Vec<f32> = (0..RATE * 3).map(|i| (1..12).map(|h| (i as f32 / RATE as f32 * 196.0 * h as f32 * std::f32::consts::TAU).sin() / h as f32).sum::<f32>() * a).collect();
        for at in [30_000, 60_000, 100_000] {
            x[at] += 0.6;
            x[at + 1] -= 0.4;
        }
        x
    };
    let mut p = Project::from_source(Arc::new(Source::new(RATE, vec![tone(0.1), tone(0.2)], Default::default())));
    let mut set = VoiceSet::of(6, 100.0);
    set.pitch = 5.0; // Normal, five semitones up
    p.tracks[0].voice = Some(set);
    p = edit::set_fx(&p, &[(0, 0)], |f| f.mix.volume_db = Some(chain::MixStep { value: -6.0, on: true })).unwrap().project;
    notes_render::refresh(&mut p, &ctl).unwrap();
    let before = p.tracks[0].blocks[0].source.data.clone();
    assert!((hz(&before[0]) - 262.0).abs() < 4.0, "{}", hz(&before[0]));
    let mut q = edit::set_fx(&p, &[(0, 0)], |f| chain::add(f, "mono", &[], RATE)).unwrap().project;
    notes_render::refresh(&mut q, &ctl).unwrap();
    let b = &q.tracks[0].blocks[0];
    assert!((hz(&b.source.data[0]) - 262.0).abs() < 4.0, "styled once: {}", hz(&b.source.data[0]));
    assert_eq!((b.source.data[0] == b.source.data[1], b.env().at(5000)), (true, p.tracks[0].blocks[0].env().at(5000)));
    assert!(q.plays_mono() && !p.plays_mono());
    assert_eq!(crate::core::render::Chunks::new(&q, 0..10, 10).channels(), 1, "exported as one channel");
    let mut q = edit::set_fx(&q, &[(0, 0)], |f| chain::toggle(f, "mono")).unwrap().project;
    notes_render::refresh(&mut q, &ctl).unwrap();
    assert!(q.tracks[0].blocks[0].source.data == before && !q.plays_mono(), "off: the stereo sound again");
    // Clicks: found under the voice, repaired there; a song keeps the list.
    let found = detect::clicks_under(&p, 0, 0..p.len(), &ctl).unwrap();
    assert_eq!(found.iter().map(|f| f.at.0 / 1000).collect::<Vec<_>>(), [29, 59, 99], "{found:?}");
    let mut q = detect::repair_found(&p, &found[..2]).unwrap().project;
    let f = q.tracks[0].blocks[0].fx.clone().unwrap();
    assert_eq!(toml::from_str::<Step>(&toml::to_string(&f.chain.0[0]).unwrap()).unwrap(), f.chain.0[0]);
    notes_render::refresh(&mut q, &ctl).unwrap();
    assert!((hz(&q.tracks[0].blocks[0].source.data[0]) - 262.0).abs() < 4.0);
    assert_eq!(detect::clicks_under(&q, 0, 0..q.len(), &ctl).unwrap().len(), 1, "only the one left");
    let mut q = edit::set_fx(&q, &[(0, 0)], |f| chain::remove(f, chain::CLICKS)).unwrap().project;
    notes_render::refresh(&mut q, &ctl).unwrap();
    assert!(q.tracks[0].blocks[0].source.data == before);
}

/// A click found on a reversed, faster block is shown where it is heard and repaired in the recording; its other half (a cut) shares the list.
#[test]
fn a_click_is_found_through_speed_and_reverse_and_shared_by_the_pieces() {
    use crate::core::detect;
    let ctl = TaskCtl::default();
    let mut x: Vec<f32> = sine(96_000).data[0].clone();
    x[60_000] += 0.7;
    let p = project(&Arc::new(Source::new(RATE, vec![x], Default::default())));
    let p = with_fx(&p, &[("speed", vec![2.0]), ("reverse", vec![])]);
    let p = edit::split_at(&p, &[0], 30_000).unwrap().project;
    let found = detect::clicks_under(&p, 0, 0..p.len(), &ctl).unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].at.0 <= 60_000 && found[0].at.1 > 60_000);
    assert!(found[0].click.range.start.abs_diff(18_000) < 20, "{found:?}");
    let q = detect::repair_found(&p, &found).unwrap().project;
    let b = &q.tracks[0].blocks;
    assert!(b.len() == 2 && b[0].fx.as_ref().unwrap().chain == b[1].fx.as_ref().unwrap().chain);
}

/// The clicks are frames of the audio: they follow it to another rate.
#[test]
fn repaired_clicks_stay_repaired_after_a_rate_change() {
    let ctl = TaskCtl::default();
    let mut x = sine(48_000).data[0].clone();
    x[30_000] += 0.7;
    let p = project(&Arc::new(Source::new(RATE, vec![x], Default::default())));
    let found = crate::core::detect::clicks_under(&p, 0, 0..p.len(), &ctl).unwrap();
    let mut p = crate::core::detect::repair_found(&p, &found).unwrap().project;
    settle(&mut p);
    let clip = edit::Clip::from_source(Arc::new(Source::new(96_000, vec![vec![0.0; 100]], Default::default())));
    let mut q = edit::insert_as_track(&p, 0, &clip, "b", &ctl).unwrap().project;
    settle(&mut q);
    let near = &q.tracks[0].blocks[0].source.data[0][59_900..60_100];
    let worst = near.iter().enumerate().map(|(i, v)| (v - (0.6 * ((59_900 + i) as f32 * 440.0 * std::f32::consts::TAU / 96_000.0).sin())).abs()).fold(0.0, f32::max);
    assert!(worst < 0.1, "0.7 as recorded, {worst} left");
}

/// The order of the chain is heard, a song of before renders as it did, and undo gives the same samples back.
#[test]
fn a_chain_runs_in_its_own_order() {
    let dry = sine(24_000);
    let of = |chain: Vec<Step>| chain::render(&dry, &FxKey { dry_id: dry.id, dry_start: 0, dry_len: 24_000, chain, voice: None }, &TaskCtl::default()).unwrap();
    let (echo, drive) = (Step::new("echo", vec![70.0]), Step::new("drive", vec![80.0]));
    let old = of(vec![drive.clone(), echo.clone()]);
    let new = of(vec![echo.clone(), drive.clone()]);
    assert!(old.data != new.data);
    assert!(old.data == of(chain::Chain(vec![echo, drive]).by_kind().0).data, "an older song's list: Drive first, as it was rendered");
    let mut ed = crate::core::editor::Editor::new(project(&dry), None);
    let wait = |ed: &mut crate::core::editor::Editor| while ed.is_locked() || ed.is_rendering() {
        ed.poll();
        std::thread::sleep(std::time::Duration::from_millis(2));
    };
    ed.set_fx(&[(0, 0)], |f| {
        f.chain.set("drive", vec![80.0]);
        f.chain.set("echo", vec![70.0]);
    }).unwrap();
    wait(&mut ed);
    assert!(ed.project().tracks[0].blocks[0].source.data == old.data);
    ed.set_fx(&[(0, 0)], |f| f.chain.arrange(&["echo", "drive"])).unwrap();
    wait(&mut ed);
    assert!(ed.project().tracks[0].blocks[0].source.data == new.data);
    ed.undo().unwrap();
    wait(&mut ed);
    assert!(ed.project().tracks[0].blocks[0].source.data == old.data);
}

/// Speed and Reverse after an echo: the sound still begins where the block does, the tail is after it.
#[test]
fn speed_and_reverse_after_an_echo_keep_the_place_of_the_sound() {
    let dry = sine(24_000);
    for (last, body) in [(Step::new("speed", vec![2.0]), 12_000), (Step::new("speed", vec![0.5]), 48_000), (Step::new("reverse", vec![]), 24_000)] {
        let key = FxKey { dry_id: dry.id, dry_start: 0, dry_len: 24_000, chain: vec![Step::new("echo", vec![70.0]), last.clone()], voice: None };
        let out = chain::render(&dry, &key, &TaskCtl::default()).unwrap();
        let g = Geo::of(&key, out.len());
        assert_eq!((g.body, g.tail() > 0), (body, last.key == "speed"), "{last:?}");
        let rms = |x: &[f32]| (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
        assert!(rms(&out.data[0][1000..3000]) > 0.1, "{last:?}: the sound from the start");
        assert!(last.key != "reverse" || out.data[0][0].abs() < 0.01, "no click where the ringing was cut");
    }
    let p = with_fx(&project(&dry), &[("mono", vec![]), ("reverb", vec![40.0])]);
    assert!(p.plays_mono(), "a new effect goes before Convert to mono");
    let mut p = edit::set_fx(&p, &[(0, 0)], |f| f.chain.arrange(&["mono", "reverb"])).unwrap().project;
    settle(&mut p);
    assert!(!p.plays_mono(), "a room after it has two sides");
}

/// B2: a tail cut short by the next block keeps its length when the block is rendered again (the song is opened), whatever the speed.
#[test]
fn a_cut_tail_keeps_its_length_when_the_song_is_opened_again() {
    let rate = 8_000;
    let mut lost = Vec::new();
    for len in 3_000u64..3_020 {
        for speed in [1.25f32, 0.8, 1.1] {
            let src = Arc::new(Source::new(rate, vec![(0..len).map(|i| (i as f32 * 0.1).sin() * 0.5).collect()], Default::default()));
            let mut p = Project::from_source(src.clone());
            // The next block starts 700 frames into the tail.
            let next = (len as f32 / speed) as u64 + 700;
            p.tracks[0].blocks.push(Block { offset: next, source: src, start: 0, len, fx: None, name: None });
            let mut p = edit::set_fx(&p, &[(0, 0)], |f| {
                chain::add(f, "speed", &[speed], rate);
                chain::add(f, "echo", &[50.0], rate);
            })
            .unwrap()
            .project;
            notes_render::refresh(&mut p, &TaskCtl::default()).unwrap();
            let made = p.tracks[0].blocks[0].len;
            let b = &mut p.tracks[0].blocks[0];
            b.source = Arc::new(b.source.with_data(Vec::new())); // not in memory, as when a song is opened
            notes_render::refresh(&mut p, &TaskCtl::default()).unwrap();
            if p.tracks[0].blocks[0].len != made {
                lost.push((len, speed, made, p.tracks[0].blocks[0].len));
            }
        }
    }
    assert!(lost.is_empty(), "{lost:?}");
}

//! Offline rendering: notes to audio with the same synth that plays live. A note source's audio is
//! this render of its notes with its sound: made when a take ends, when a song loads and when the
//! track's sound changes (`refresh`). Also the preset phrases of `micus-cli dev-presets`.

use super::{bank::Bank, params, sample, sung::{glide_ms, loudness_of}, take::Played, Bend, Note, NoteEvent, NoteSrc, Sound, Synth, BEND_RANGE};
use crate::core::{
    decode,
    effects::{
        chain::{self, BlockFx, Chain, FxKey, Geo, Mix},
        psola::{tonic_of, Pitch},
        VoiceFx, VoiceSet,
    },
    kept, log,
    model::{Block, Project, Source, Track},
    session, sys,
    task::{lower_priority, TaskCtl},
    Error, Result,
};
use std::{
    collections::{BTreeMap, HashSet},
    sync::{
        atomic::{AtomicUsize, Ordering::Relaxed},
        Arc, Mutex,
    },
    time::Duration,
};

/// The longest stretch rendered between two looks at the cancel flag (~1.4 s of audio).
const STEP: u64 = 1 << 16;

/// `notes` (positions in samples at `rate`) played with `sound`, then `tail` samples of ring-out. Left and right.
pub fn notes(sound: &Sound, notes: &[Note], rate: u32, tail: u64) -> [Vec<f32>; 2] {
    let total = notes.iter().map(|n| n.start + n.len).max().unwrap_or(0) + tail;
    notes_to(sound, notes, &[], rate, total, 0, false, &TaskCtl::default()).expect("not cancelled")
}

/// `notes` played with `sound` into exactly `total` frames: what is still ringing at the end is cut,
/// notes that start after it are left out. Deterministic: the same notes and sound give the same samples.
/// `moves`: see `NoteSrc::moves`.
/// `bright` (a sung take with Voice → brightness): each note's loudness opens the filter, as the live voice does.
/// `tune` above 0 (a sung take): a note that starts where the one before ends is the same voice sliding on, not a new attack.
#[allow(clippy::too_many_arguments)] // a take's parts, for its one caller
pub fn notes_to(sound: &Sound, notes: &[Note], moves: &[(u64, NoteEvent)], rate: u32, total: u64, tune: u8, bright: bool, ctl: &TaskCtl) -> Result<[Vec<f32>; 2]> {
    played_by(Run::new(Synth::new(rate), sound, rate), notes, moves, total, tune, bright, ctl)
}

/// `notes` as a vocoder needs them (see `Synth::carrier`).
pub fn carrier(sound: &Sound, notes: &[Note], rate: u32, total: u64, ctl: &TaskCtl) -> Result<[Vec<f32>; 2]> {
    played_by(Run::new(Synth::carrier(rate), sound, rate), notes, &[], total, 0, false, ctl)
}

fn played_by(mut run: Run, notes: &[Note], moves: &[(u64, NoteEvent)], total: u64, tune: u8, bright: bool, ctl: &TaskCtl) -> Result<[Vec<f32>; 2]> {
    // The length of a take in a song file is not trusted: a damaged index must not ask for terabytes (the allocation would abort).
    decode::check_fits(total.saturating_mul(8), sys::free_ram())?;
    let events = events_of(notes, moves, run.rate, tune, bright);
    if !run.began(&events) {
        run = Run::new(Synth::new(run.rate), &run.sound, run.rate);
    }
    run.go(&events, total, ctl)?;
    Ok(run.out.map(|mut side| {
        side.shrink_to_fit(); // one that grew with its take has room left
        side
    }))
}

/// What the synth is told, in order.
fn events_of(notes: &[Note], moves: &[(u64, NoteEvent)], rate: u32, tune: u8, bright: bool) -> Vec<(u64, NoteEvent)> {
    let mut events: Vec<(u64, NoteEvent)> = Vec::with_capacity(notes.len() * 2);
    // A take with bent notes (a sung one) sets the wheel at the start of every note: the wheel is shared.
    let any_bend = notes.iter().any(|n| n.bend != Bend::NONE);
    let wheel = |cents: i16| NoteEvent::Pitch(cents as f32 / (BEND_RANGE * 100.0));
    let tied = |i: usize| tune > 0 && i > 0 && i < notes.len() && notes[i - 1].start + notes[i - 1].len == notes[i].start;
    // Where a slide takes a note over, the note before does not end and the next one does not start.
    let (mut left, mut reached) = (HashSet::new(), HashSet::new());
    for (t, e) in moves {
        if let NoteEvent::Slide { from, to, .. } = e {
            left.insert((*t, *from));
            reached.insert((*t, *to));
        }
    }
    for (i, n) in notes.iter().enumerate() {
        if any_bend {
            events.push((n.start, wheel(n.bend.at(0))));
            // The curve in 5 ms steps: the synth smooths a step over a few ms, not over a long glide.
            let step = (rate as u64 / 200).max(1);
            if n.bend != Bend::NONE {
                events.extend((1..).map(|k| k * step).take_while(|t| *t < n.len).map(|t| (n.start + t, wheel(n.bend.at(t as u32)))));
            }
        }
        if bright && !tied(i) {
            events.push((n.start, NoteEvent::Brightness(loudness_of(n.velocity))));
        }
        if tied(i) {
            events.push((n.start, NoteEvent::Slide { from: notes[i - 1].key, to: n.key, ms: glide_ms(tune) }));
        } else if !reached.contains(&(n.start, n.key)) {
            events.push((n.start, NoteEvent::NoteOn { key: n.key, velocity: n.velocity }));
        }
        if !tied(i + 1) && !left.contains(&(n.start + n.len, n.key)) {
            events.push((n.start + n.len, NoteEvent::NoteOff { key: n.key }));
        }
    }
    events.extend_from_slice(moves);
    // Stable: a note that ends where the next begins is released first, and what moves then moves before it. A bend comes last: its note is there.
    events.sort_by_key(|(t, e)| (*t, match e { NoteEvent::NoteOn { .. } => 1, NoteEvent::Bend { .. } => 2, _ => 0 }));
    events
}

/// A rendering on its way: the synth as it is at the end of `out`, and what it was told so far.
struct Run {
    synth: Synth,
    sound: Sound,
    rate: u32,
    out: [Vec<f32>; 2],
    told: Vec<(u64, NoteEvent)>,
}

impl Run {
    fn new(mut synth: Synth, sound: &Sound, rate: u32) -> Run {
        // A recorded instrument that is on disk is waited for (an export never holds the oscillator in its place).
        Bank::global().load(sound.instrument());
        if sound.sample() > 0 {
            sample::Samples::global().load(sound.sample());
        }
        synth.jump_to(*sound);
        Run { synth, sound: *sound, rate, out: Default::default(), told: Vec::new() }
    }

    /// Whether what it played is how `events` begin.
    fn began(&self, events: &[(u64, NoteEvent)]) -> bool {
        events.starts_with(&self.told) && events.get(self.told.len()).is_none_or(|e| e.0 >= self.out[0].len() as u64)
    }

    /// Plays `events` on, up to the frame `to`.
    fn go(&mut self, events: &[(u64, NoteEvent)], to: u64, ctl: &TaskCtl) -> Result<()> {
        let mut at = self.out[0].len() as u64;
        let more = (to.max(at) - at) as usize;
        self.out.iter_mut().for_each(|side| side.reserve(more));
        while at < to {
            ctl.check()?;
            ctl.set_progress(at as f32 / to as f32);
            while let Some(e) = events.get(self.told.len()).filter(|e| e.0 <= at) {
                self.synth.event(e.1);
                self.told.push(*e);
            }
            let next = events.get(self.told.len()).map_or(to, |e| e.0).min(to).min(at + STEP);
            self.out.iter_mut().for_each(|side| side.resize(next as usize, 0.0));
            let [l, r] = &mut self.out;
            self.synth.render(&mut l[at as usize..], &mut r[at as usize..]);
            at = next;
        }
        Ok(())
    }
}

/// How far from now what was played may still change (it comes with the sound's own delay).
const SETTLED_SECS: u64 = 1;

/// A take rendered while it is recorded, so that its block is there at the stop: only what is left is rendered then. It stops where a note
/// does something, as the whole rendering would, so the two are the same to the bit.
#[derive(Clone, Default)]
pub struct Ahead(Arc<Mutex<Option<Run>>>);

impl std::fmt::Debug for Ahead {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Ahead")
    }
}

impl Ahead {
    /// The take so far, `now` frames long: renders it on, on a thread of its own. Nothing when that is not over since the last time.
    pub fn follow(&self, sound: Sound, channels: u16, (notes, moves): Played, rate: u32, now: u64) {
        if self.0.try_lock().is_err() {
            return;
        }
        let (run, sound) = (self.0.clone(), heard(sound, channels));
        let work = move || {
            lower_priority();
            let events = events_of(&notes, &moves, rate, 0, false);
            let sure = now.saturating_sub(rate as u64 * SETTLED_SECS);
            let Some(to) = events.iter().map(|e| e.0).take_while(|t| *t <= sure).last() else { return };
            let mut run = run.lock().unwrap_or_else(|e| e.into_inner());
            // A knob turned meanwhile, or a note that changed after all: from the start.
            let mut on = run.take().filter(|r| r.sound == sound && r.rate == rate && r.began(&events)).unwrap_or_else(|| Run::new(Synth::new(rate), &sound, rate));
            if decode::check_fits(to * 8, sys::free_ram()).and_then(|()| on.go(&events, to, &TaskCtl::default())).is_ok() {
                *run = Some(on);
            }
        };
        if let Err(e) = std::thread::Builder::new().name("ahead".into()).spawn(work) {
            log::line(&format!("recording notes: {e}"));
        }
    }

    /// Frames rendered so far.
    #[cfg(test)]
    pub fn frames(&self) -> usize {
        self.0.lock().unwrap().as_ref().map_or(0, |r| r.out[0].len())
    }
}

/// One channel has no sides: a sound to one side would only be quieter.
fn heard(mut sound: Sound, channels: u16) -> Sound {
    if channels <= 1 {
        sound.set(params::index("pan"), 0.0);
    }
    sound
}

/// A note source with its audio rendered (the same id): every channel of the project, from the source's notes and sound.
pub fn render_source(s: &Source, ctl: &TaskCtl) -> Result<Source> {
    render_on(s, &Ahead::default(), ctl)
}

/// `render_source` of a take of which `ahead` has rendered the beginning.
pub fn render_on(s: &Source, ahead: &Ahead, ctl: &TaskCtl) -> Result<Source> {
    let Some(n) = &s.notes else { return Ok(s.with_data(Vec::new())) };
    let file = kept::take(s);
    if let Some(data) = file.as_deref().map(|f| kept::read(f, ctl)).transpose()?.flatten() {
        let mut out = s.with_data(data);
        if n.stand_in {
            out.notes = Some(Arc::new(NoteSrc { stand_in: false, ..(**n).clone() }));
        }
        return Ok(out);
    }
    let sound = heard(n.sound, s.channels());
    let run = ahead.0.lock().unwrap_or_else(|e| e.into_inner()).take().filter(|r| r.sound == sound && r.rate == s.rate);
    let run = run.unwrap_or_else(|| Run::new(Synth::new(s.rate), &sound, s.rate));
    let [mut l, mut r] = played_by(run, &n.notes, &n.moves, s.len(), n.voice.as_ref().map_or(0, |v| v.tune), n.voice.as_ref().is_some_and(|v| v.opts.bright), ctl)?;
    // A long sound still rings where its audio ends (`TAIL_SECS`): it goes out in 50 ms instead of a click.
    let fade = (s.rate as usize / 20).min(l.len());
    for c in [&mut l, &mut r] {
        c.iter_mut().rev().take(fade).enumerate().for_each(|(i, x)| *x *= i as f32 / fade as f32);
    }
    let data = match s.channels() {
        0 | 1 => vec![l.iter().zip(&r).map(|(a, b)| (a + b) * 0.5).collect()],
        c => [l, r].into_iter().chain((2..c).map(|_| vec![0.0; s.len() as usize])).collect(),
    };
    let mut out = s.with_data(data);
    let stand_in = !Bank::global().is_ready(n.sound.instrument());
    if stand_in != n.stand_in {
        out.notes = Some(Arc::new(NoteSrc { stand_in, ..(**n).clone() }));
    }
    Ok(out)
}

/// Frames up to the last one louder than -60 dB: where a rendered take is over, ring-out included.
pub fn audible_end(data: &[Vec<f32>]) -> u64 {
    let len = data.first().map_or(0, Vec::len);
    (0..len).rev().find(|&i| data.iter().any(|c| c[i].abs() > 0.001)).map_or(0, |i| i as u64 + 1)
}

/// Makes the note sources follow their track's sound: a block whose source was
/// rendered with another sound (the sound changed, or the block came from a track with another one) gets a
/// new source of the same notes rendered with this track's sound. Nothing else changes: offsets and lengths stay.
/// Then the block effects: every cache that is not what its block's chain asks for is made again (see `refresh_fx`).
/// Returns what `refresh_fx` had to skip.
pub fn refresh(p: &mut Project, ctl: &TaskCtl) -> Result<Option<String>> {
    refresh_with(p, &[], &Ready::default(), ctl)
}

/// `refresh` with the effects caches that are in memory already (`made`: the undo steps' ones) and where each finished take goes (`ready`).
pub fn refresh_with(p: &mut Project, made: &[Arc<Source>], ready: &Ready, ctl: &TaskCtl) -> Result<Option<String>> {
    refresh_notes(p, ready, ctl)?;
    refresh_fx(p, made, ctl)
}

/// The takes rendered so far: (track id, id of the source it replaces, the new one). What a cancelled render leaves is not lost.
pub type Ready = Mutex<Vec<(u64, u64, Arc<Source>)>>;

/// Renders the note sources of `stale`, several at a time.
pub fn refresh_notes(p: &mut Project, ready: &Ready, ctl: &TaskCtl) -> Result<()> {
    refresh_notes_on(p, cores(), ready, ctl)
}

/// How many threads work side by side: one core is left to the window and the sound.
fn cores() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get()).saturating_sub(1)
}

/// The audio of `todo`, read back or made again, several at a time. A file that is no longer the one the song plays (another
/// one took its name, or it is damaged) comes back as missing: one lost file never keeps the rest of the song from opening.
pub fn load(todo: &[Arc<Source>], ctl: &TaskCtl) -> Result<Vec<Arc<Source>>> {
    let done = Mutex::new(Vec::new());
    side_by_side(todo, |s| s, cores(), ctl, |s, ctl| {
        let s = Arc::new(match session::load(s, ctl) {
            Err(Error::Msg(why) | Error::Unsupported(why)) if s.notes.is_none() => {
                log::line(&format!("song: {why}"));
                s.with_data(Vec::new()).into_missing()
            }
            r => r?,
        });
        done.lock().unwrap_or_else(|e| e.into_inner()).push(s);
        Ok(())
    })?;
    Ok(done.into_inner().unwrap_or_else(|e| e.into_inner()))
}

fn refresh_notes_on(p: &mut Project, threads: usize, ready: &Ready, ctl: &TaskCtl) -> Result<()> {
    let todo = stale(p);
    side_by_side(&todo, |(_, s)| s, threads, ctl, |(t, old), ctl| {
        let (track, Some(notes)) = (&p.tracks[*t], &old.notes) else { return Ok(()) };
        let new = Source::note(old.rate, old.channels(), old.len(), old.info.clone(), NoteSrc { sound: if notes.frozen.is_some() { notes.sound } else { track.instrument.sound }, stand_in: false, ..(**notes).clone() });
        let new = Arc::new(render_source(&new, ctl)?);
        ready.lock().unwrap_or_else(|e| e.into_inner()).push((track.id, old.id, new));
        Ok(())
    })?;
    put(p, &ready.lock().unwrap_or_else(|e| e.into_inner()));
    Ok(())
}

/// `f` on each of `todo`, on `threads` threads (they are independent). The first error ends it.
fn side_by_side<T: Sync>(todo: &[T], source: impl Fn(&T) -> &Arc<Source>, threads: usize, ctl: &TaskCtl, f: impl Fn(&T, &TaskCtl) -> Result<()> + Sync) -> Result<()> {
    if todo.is_empty() {
        return Ok(());
    }
    // Each thread holds a take twice (the synth's two sides, then the source's): never more than half of the free memory together.
    let biggest = todo.iter().map(|t| source(t).len() * 16).max().unwrap_or(0).max(1);
    let threads = threads.min(sys::free_ram().map_or(1, |r| r / 2 / biggest) as usize).clamp(1, todo.len());
    let parts: Vec<TaskCtl> = todo.iter().map(|_| ctl.beside()).collect();
    let (next, failed) = (AtomicUsize::new(0), Mutex::new(None));
    #[cfg(test)]
    let (bank, kept) = (Bank::global(), kept::dir());
    let work = || {
        #[cfg(test)] // the bank and the folder a test installed are its thread's
        {
            super::bank::TEST_BANK.with(|b| *b.borrow_mut() = Some(bank.clone()));
            kept::TEST_DIR.with(|d| *d.borrow_mut() = kept.clone());
        }
        lower_priority();
        while let Some((t, part)) = Some(next.fetch_add(1, Relaxed)).and_then(|i| Some((todo.get(i)?, &parts[i]))) {
            if failed.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
                return;
            }
            if let Err(e) = f(t, part) {
                return *failed.lock().unwrap_or_else(|e| e.into_inner()) = Some(e);
            }
            part.set_progress(1.0);
        }
    };
    std::thread::scope(|s| {
        let running: Vec<_> = (0..threads).map(|_| s.spawn(work)).collect();
        while !running.iter().all(|t| t.is_finished()) {
            ctl.set_progress(parts.iter().map(TaskCtl::progress).sum::<f32>() / parts.len() as f32);
            std::thread::sleep(Duration::from_millis(5));
        }
    });
    failed.into_inner().unwrap_or_else(|e| e.into_inner()).map_or(Ok(()), Err)
}

/// Puts rendered takes in their tracks.
pub fn put(p: &mut Project, ready: &[(u64, u64, Arc<Source>)]) {
    for (track, old, new) in ready {
        if let Some(t) = p.track_index(*track) {
            p.tracks[t].swap_source(*old, new);
        }
    }
}

/// True when something is left for `refresh` to do.
pub fn pending(p: &Project) -> bool {
    !stale(p).is_empty() || !fx_stale(p).is_empty()
}

/// Silence in the blocks `refresh` has yet to make again: for the player, while it does. Never for what is saved or exported.
pub fn hush_stale(p: &mut Project) {
    let (takes, fx) = (stale(p), fx_stale(p));
    for (t, track) in p.tracks.iter_mut().enumerate() {
        for (i, b) in track.blocks.iter_mut().enumerate() {
            if fx.contains(&(t, i)) || takes.iter().any(|(k, s)| *k == t && s.id == b.dry().id) {
                b.source = Arc::new(b.source.with_data(Vec::new()));
            }
        }
    }
}

/// What a voice track's audio blocks are rendered with: its voice setting in the track's key, and its instrument (the vocoder styles' carrier).
/// Nothing when the voice is left as it was sung: the blocks play the recording itself.
pub fn voice_of(t: &Track) -> Option<VoiceFx> {
    t.voice.filter(|v| !v.is_dry()).map(|set| VoiceFx::new(VoiceSet { tonic: voice_key(t, None), ..set }, &t.instrument.sound))
}

/// The key a track's voice is tuned to: the `song`'s (scale, key) while it has no take, then the one its first take got, else the one its takes
/// are sung in (a song in All notes, or made before the song's key counted).
pub fn voice_key(t: &Track, song: Option<(u8, u8)>) -> Option<u8> {
    match song {
        Some(song) if sung_parts(t).is_empty() => major_key(song),
        _ => t.voice.and_then(|v| v.tonic).or_else(|| tonic(t)),
    }
}

/// The key of the major scale with the notes of the song's `scale` on `key`; `None` for All notes.
pub fn major_key((scale, key): (u8, u8)) -> Option<u8> {
    match scale {
        0 => None,
        2 | 4 => Some((key + 3) % 12), // Minor, Blues
        _ => Some(key),
    }
}

/// A sung part: source id, first frame, length.
type Part = (u64, u64, u64);

/// How long each pitch class is sung in the parts listened to so far (a source's audio never changes).
static SUNG: Mutex<BTreeMap<Part, [f32; 12]>> = Mutex::new(BTreeMap::new());

/// The audio parts a track's voice blocks sing, each once (the pieces of a cut block share theirs).
fn sung_parts(t: &Track) -> BTreeMap<Part, &Arc<Source>> {
    let part = |b: &Block| b.fx.as_ref().map_or((b.source.id, b.start, b.len), |f| (f.dry.id, f.dry_start, f.dry_len));
    t.blocks.iter().filter(|b| b.dry().notes.is_none()).map(|b| (part(b), b.dry())).collect()
}

/// The key (0 = C) of all the track's sung blocks together, so its takes and the live voice share one scale; `None` while none was listened to.
pub fn tonic(t: &Track) -> Option<u8> {
    let known = SUNG.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = [0.0; 12];
    for h in sung_parts(t).keys().filter_map(|p| known.get(p)) {
        all.iter_mut().zip(h).for_each(|(a, h)| *a += h);
    }
    all.iter().any(|v| *v > 0.0).then(|| tonic_of(&all) as u8)
}

/// Forgets the parts of a song just opened: source ids are only unique inside a song, another one may have used the same.
pub fn forget_sung(p: &Project) {
    let ids: Vec<u64> = p.tracks.iter().flat_map(|t| sung_parts(t).into_keys()).map(|k| k.0).collect();
    SUNG.lock().unwrap_or_else(|e| e.into_inner()).retain(|k, _| !ids.contains(&k.0));
}

/// Listens to the sung parts of the voice tracks that were not yet (see `tonic`).
fn listen(p: &Project, ctl: &TaskCtl) -> Result<()> {
    let known = |part: &Part| SUNG.lock().unwrap_or_else(|e| e.into_inner()).contains_key(part);
    for (part, s) in p.tracks.iter().filter(|t| t.voice.is_some()).flat_map(sung_parts) {
        if !s.is_loaded() || s.is_missing() || known(&part) {
            continue;
        }
        let (from, to) = (part.1.min(s.len()) as usize, (part.1 + part.2).min(s.len()) as usize);
        let mono: Vec<f32> = (from..to).map(|i| s.data.iter().map(|c| c[i]).sum::<f32>() / s.data.len() as f32).collect();
        let classes = Pitch::analyse(&mono, s.rate, ctl)?.classes();
        SUNG.lock().unwrap_or_else(|e| e.into_inner()).insert(part, classes);
    }
    Ok(())
}

/// Blocks (track, index) whose effects cache is not what the chain asks for: another chain or dry, a cache that is not in memory,
/// or effects taken off; a voice track's audio blocks, whose voice or instrument is not the cache's. Not those whose audio cannot be
/// read (missing, not loaded yet).
pub fn fx_stale(p: &Project) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for (t, track) in p.tracks.iter().enumerate() {
        let voice = voice_of(track);
        for (i, b) in track.blocks.iter().enumerate() {
            // A voice track's plain audio block has no effects yet: it gets them (empty ones, the voice is the track's) when rendered.
            if b.fx.is_none() && voice.is_some() && b.source.notes.is_none() && b.source.fx_key.is_none() && b.source.is_loaded() && !b.source.is_missing() {
                out.push((t, i));
                continue;
            }
            let Some(f) = &b.fx else { continue };
            let key = f.key(voice.as_ref());
            let stale = match &key {
                Some(k) => (b.source.fx_key.as_ref() != Some(k) || !b.source.is_loaded()) && f.dry.is_loaded() && !f.dry.is_missing(),
                None => b.source.fx_key.is_some(),
            };
            if stale {
                out.push((t, i));
            }
        }
    }
    out
}

/// Makes the effects caches of `fx_stale` blocks: one render per distinct key (cut pieces share it), then each block
/// is moved onto it (see `land_cache`). Blocks whose effects were taken off go back to their own audio. A block whose effects
/// can't be made (no memory) keeps the audio it has, and the others get theirs: the message says which one and why.
/// `kept`: caches in memory already (an undo step's), used again instead of rendered: an effect turned off and on is there at once.
pub fn refresh_fx(p: &mut Project, kept: &[Arc<Source>], ctl: &TaskCtl) -> Result<Option<String>> {
    listen(p, ctl)?;
    let todo = fx_stale(p);
    let mut made: Vec<(FxKey, Arc<Source>)> = kept.iter().filter(|s| s.is_loaded()).filter_map(|s| Some((s.fx_key.clone()?, s.clone()))).collect();
    let mut skipped = None;
    for (n, &(t, i)) in todo.iter().enumerate() {
        let voice = voice_of(&p.tracks[t]);
        let b = &mut p.tracks[t].blocks[i];
        let f = b.fx.get_or_insert_with(|| Arc::new(BlockFx { chain: Chain::default(), mix: Mix::default(), dry: b.source.clone(), dry_start: b.start, dry_len: b.len })).clone();
        let cache = match f.key(voice.as_ref()) {
            Some(k) => match made.iter().find(|(m, _)| *m == k) {
                Some((_, c)) => Some(c.clone()),
                None => {
                    ctl.set_part(n, todo.len());
                    let c = match chain::render(&f.dry, &k, ctl) {
                        Ok(c) => Arc::new(c),
                        Err(Error::Cancelled) => return Err(Error::Cancelled),
                        Err(e) => {
                            let what = format!("The effects of {} could not be made, it plays without them: {e}", b.label());
                            log::line(&what);
                            skipped.get_or_insert(what);
                            continue;
                        }
                    };
                    made.push((k, c.clone()));
                    Some(c)
                }
            },
            None => None,
        };
        let next = p.tracks[t].blocks.get(i + 1).map(|b| b.offset);
        land_cache(&mut p.tracks[t].blocks[i], next, cache);
    }
    // A piece that showed only an effect's tail has nothing left without it.
    p.tracks.iter_mut().for_each(|t| t.blocks.retain(|b| b.len > 0));
    Ok(skipped)
}

/// Moves `b` from the audio it plays (its dry, or an older cache) onto `cache` (`None`: back onto its dry), keeping what it shows:
/// the same part of the dry range, and the tail if it showed all of it (so adding an echo makes the block longer, taking it off gives the
/// length back, a tail the user trimmed stays trimmed; a piece of only tail stays as far into it, or ends with no length). It never grows over the next block.
fn land_cache(b: &mut Block, next: Option<u64>, cache: Option<Arc<Source>>) {
    let f = b.fx.clone().expect("effects");
    let (s, e) = (b.start, b.start + b.len);
    // What it shows, in the dry range: from, to, how much of the tail and how far into it, and whether it reached the end of its audio.
    let (lo, hi, tail_used, skip, at_end) = match &b.source.fx_key {
        Some(k) => {
            let g = Geo::of(k, b.source.len());
            let (x, y) = (g.to_dry(s), g.to_dry(e.min(g.body)));
            (x.min(y), x.max(y), e.saturating_sub(g.body.max(s)), s.saturating_sub(g.body), e >= b.source.len())
        }
        None => {
            let (x, y) = (s.saturating_sub(f.dry_start).min(f.dry_len), e.saturating_sub(f.dry_start).min(f.dry_len));
            (x, y, 0, 0, y >= f.dry_len)
        }
    };
    let (source, start, len) = match &cache {
        Some(c) => {
            let g = Geo::of(c.fx_key.as_ref().expect("a cache"), c.len());
            let (x, y) = (g.from_dry(lo), g.from_dry(hi));
            // A tail follows the whole body: `hi`, rounded there and back, can miss its end by a frame.
            let (ns, ne) = (x.min(y) + skip, if tail_used > 0 { g.body } else { x.max(y) } + skip);
            let end = if at_end { c.len() } else if ne >= g.body { (ne + tail_used).min(c.len()) } else { ne };
            (c.clone(), ns, end.saturating_sub(ns))
        }
        None => (f.dry.clone(), f.dry_start + lo, hi - lo),
    };
    b.len = next.map_or(len, |n| len.min(n.saturating_sub(b.offset)));
    b.source = source;
    b.start = start;
    if cache.is_none() && f.is_empty() {
        b.fx = None;
    }
}

/// (track index, source) pairs that `refresh` would render again, one per source per track: the track's sound is not the one
/// the source was rendered with (a block made sound keeps its own), or it was rendered with the oscillator for an instrument that is ready now.
pub fn stale(p: &Project) -> Vec<(usize, Arc<Source>)> {
    let bank = Bank::global();
    let mut out: Vec<(usize, Arc<Source>)> = Vec::new();
    for (t, track) in p.tracks.iter().enumerate() {
        let ins = &track.instrument;
        for b in &track.blocks {
            let dry = b.dry();
            if dry.notes.as_ref().is_some_and(|n| n.frozen.is_none() && n.sound != ins.sound || (n.stand_in && bank.is_ready(n.sound.instrument()))) && !out.iter().any(|(i, s)| *i == t && s.id == dry.id) {
                out.push((t, dry.clone()));
            }
        }
    }
    out
}

/// A rendered note block for tests: `len` frames of `notes` at `offset`, over a source with the usual tail.
#[cfg(test)]
pub(crate) fn test_block(rate: u32, channels: u16, offset: u64, len: u64, notes: Vec<Note>, sound: Sound) -> crate::core::model::Block {
    let info = crate::core::model::SourceInfo { name: "take".into(), ..Default::default() };
    let s = Source::note(rate, channels, len + rate as u64 * super::TAIL_SECS, info, NoteSrc { notes, moves: Arc::default(), sound, voice: None, stand_in: false, frozen: None });
    crate::core::model::Block { offset, source: Arc::new(render_source(&s, &TaskCtl::default()).unwrap()), start: 0, len, fx: None, name: None }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// D12: several threads give the same samples as one, and what is finished when a render is cancelled is kept.
    #[test]
    fn takes_rendered_side_by_side_are_the_same_as_one_by_one() {
        let _one = crate::core::task::heavy();
        let rate = 48_000;
        let mut p = Project { sample_rate: rate, channels: 2, tracks: Vec::new(), ..Default::default() };
        for i in 0..6u8 {
            // The first is long: side by side, a short one is ready before it.
            let len = if i == 0 { 48_000 * 60 } else { 48_000 };
            let notes = (0..len / 6_000).map(|n| Note { start: n * 6_000, len: 5_000, key: 50 + i + (n % 8) as u8, velocity: 100, bend: Default::default() }).collect();
            let mut t = Track::new(format!("{i}"), vec![test_block(rate, 2, 0, len, notes, Sound::default())]);
            t.instrument.sound.set(params::index("shape"), 0.1 + i as f32 * 0.1);
            t.instrument.sound.set(params::index("chorus"), 0.5);
            p.tracks.push(t);
        }
        assert_eq!(stale(&p).len(), 6);
        let render = |threads: usize| {
            let (mut q, ready) = (p.clone(), Ready::default());
            refresh_notes_on(&mut q, threads, &ready, &TaskCtl::default()).unwrap();
            assert!(stale(&q).is_empty());
            let first = ready.lock().unwrap()[0].0;
            (q, first)
        };
        let ((one, a), (many, b)) = (render(1), render(4));
        assert!(a == p.tracks[0].id && b != a, "four threads do not wait for the long take");
        for (a, b) in one.tracks.iter().zip(&many.tracks) {
            assert!(a.blocks[0].source.data == b.blocks[0].source.data && !a.blocks[0].source.data[0].is_empty());
        }
        let ctl = TaskCtl::default();
        ctl.cancel();
        assert!(matches!(refresh_notes_on(&mut p.clone(), 4, &Ready::default(), &ctl), Err(Error::Cancelled)));
    }

    /// E9: a copy of the take was made and kept, sample for sample the same.
    #[test]
    fn the_normal_voice_plays_the_recording_and_makes_no_copy() {
        let x: Vec<f32> = (0..48_000).map(|i| (i as f32 * 220.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.4).collect();
        let mut p = Project::from_source(Arc::new(Source::new(48_000, vec![x], Default::default())));
        let id = p.tracks[0].blocks[0].source.id;
        p.tracks[0].voice = Some(VoiceSet::of(6, 100.0));
        assert!(!pending(&p));
        refresh(&mut p, &TaskCtl::default()).unwrap();
        assert!(p.tracks[0].blocks[0].source.id == id && p.tracks[0].blocks[0].fx.is_none());
        // Another style, then Normal again: back on the recording.
        p.tracks[0].voice = Some(VoiceSet { pitch: 3.0, ..VoiceSet::of(6, 100.0) });
        refresh(&mut p, &TaskCtl::default()).unwrap();
        assert!(p.tracks[0].blocks[0].source.fx_key.is_some());
        p.tracks[0].voice = Some(VoiceSet::of(6, 100.0));
        refresh(&mut p, &TaskCtl::default()).unwrap();
        assert_eq!(p.tracks[0].blocks[0].source.id, id);
    }

    /// A song just opened can hold a source id another song used: what was heard under it is not its key.
    #[test]
    fn a_song_just_opened_is_listened_to_again() {
        let x = (0..48_000).map(|i| (i as f32 * 220.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.4).collect();
        let mut p = Project::from_source(Arc::new(Source::new(48_000, vec![x], Default::default())));
        p.tracks[0].voice = Some(VoiceSet::natural());
        listen(&p, &TaskCtl::default()).unwrap();
        assert!(tonic(&p.tracks[0]).is_some());
        // The song's key is for a track with no take, and stays with the takes it was given to.
        let (mut took, empty) = (p.tracks[0].clone(), Track::new("Voice", vec![]));
        assert_eq!(voice_key(&took, Some((1, 7))), tonic(&took), "an older take keeps the key it was sung in");
        took.voice.as_mut().unwrap().tonic = Some(7);
        assert_eq!(voice_key(&took, Some((1, 2))), Some(7));
        assert_eq!([(0, 4), (1, 7), (2, 9), (3, 2), (4, 0)].map(|k| voice_key(&empty, Some(k))), [None, Some(7), Some(0), Some(2), Some(3)]);
        forget_sung(&p);
        assert!(tonic(&p.tracks[0]).is_none());
    }

    /// D25, D27: a mono song does not get quieter with the sound's pan, and what still rings at the end of the audio goes out softly.
    #[test]
    fn mono_ignores_the_pan_and_the_end_fades() {
        let mut sound = Sound::default();
        sound.set(params::index("sustain"), 1.0);
        let one = |pan: f32, ch: u16| {
            let mut s = sound;
            s.set(params::index("pan"), pan);
            let info = crate::core::model::SourceInfo::default();
            let src = Source::note(48_000, ch, 24_000, info, NoteSrc { notes: vec![Note { start: 0, len: 48_000, key: 60, velocity: 100, bend: Default::default() }], moves: Arc::default(), sound: s, voice: None, stand_in: false, frozen: None });
            render_source(&src, &TaskCtl::default()).unwrap().data
        };
        assert_eq!(one(0.0, 1), one(1.0, 1));
        assert_ne!(one(0.0, 2), one(1.0, 2));
        let x = &one(0.0, 1)[0];
        assert!(x[20_000..21_000].iter().any(|v| v.abs() > 0.02) && x[23_990..].iter().all(|v| v.abs() < 0.002), "{:?}", &x[23_990..]);
    }

    #[test]
    fn a_sung_take_with_the_filter_option_is_brighter_when_loud_and_darker_when_soft() {
        let rate = 48_000;
        let mut sound = Sound::default();
        sound.set(super::super::params::index("shape"), 0.66);
        sound.set(super::super::params::index("brightness"), 0.5);
        let bite = |velocity: u8, bright: bool| {
            let n = [Note { start: 0, len: 24_000, key: 45, velocity, bend: Default::default() }];
            let [l, _] = notes_to(&sound, &n, &[], rate, 30_000, 0, bright, &TaskCtl::default()).unwrap();
            let x = &l[4000..24_000];
            x.windows(2).map(|w| (w[1] - w[0]).powi(2)).sum::<f32>() / x.iter().map(|v| v * v).sum::<f32>()
        };
        let plain = bite(100, false);
        assert_eq!(bite(100, false), plain);
        assert!(bite(127, true) > plain * 1.3, "a loud sung note opens the filter");
        assert!(bite(40, true) < plain * 0.7, "a soft one closes it");
    }

    /// A gamepad take (slides, the swell of the takes up to v1.3.0, RT, a key two parts share) saved, read back, taken to another rate and back sounds as it did live.
    #[test]
    fn a_gamepad_take_sounds_as_it_was_heard() {
        use super::super::{pad::{self, Pad, Player}, take::NoteTake};
        let (rate, mut sound) = (48_000u32, Sound::default());
        sound.set(params::index("shape"), 0.66);
        sound.set(params::index("brightness"), 0.5);
        let dir = crate::core::session::tests::dir("padlive");
        let (mut player, mut take) = (Player::default(), NoteTake::begin(&dir, 1, 0, rate).unwrap());
        let mut synth = Synth::new(rate);
        synth.jump_to(sound);
        let (mut l, mut r, mut slid, mut lines, mut gentle) = (Vec::new(), Vec::new(), 0, 0, 0);
        for i in 0..1000u32 {
            let bend = |from: f32| ((i % 120) as f32 / 60.0 - from).clamp(0.0, 1.0);
            let mut p = Pad { left: (0.0, if i % 300 > 20 && !(485..500).contains(&i) { 1.0 } else { 0.0 }), lt: bend(1.0), rt: if i < 700 { bend(0.0) } else { 0.0 }, ..Default::default() };
            if i > 40 && !(485..500).contains(&i) {
                let a = 1.6 + i as f32 / 100.0;
                p.right = (a.cos(), a.sin());
            }
            // B (on, off), A, X, soft, sharp, the drop (all off, the sticks come back to the centre), the locks.
            for (button, from, to) in [(pad::B, 100, 400), (pad::A, 200, 420), (pad::A, 645, 755), (pad::A, 775, 779), (pad::X, 500, 640), (pad::RB, 490, 494), (pad::RB, 760, 764), (pad::LB, 800, 804), (pad::B, 820, 900), (pad::Y, 430, 480), (pad::Y, 860, 940), (pad::R3, 300, 330), (pad::L3, 590, 594), (pad::L3, 680, 684)] {
                p.buttons |= if (from..to).contains(&i) { button } else { 0 };
            }
            let s = ((i as f32 - 300.0) / 100.0).clamp(0.0, 1.0);
            // The Balance knob turned all along, from one end to the other.
            player.set_arp_style(pad::ArpStyle { balance: i as i32 / 5 - 100, ..Default::default() }, crate::core::model::TEMPO);
            // A step of the cascade with no accent, as up to v1.7.9, and a note cut short, as up to v1.12.2.
            let steps = player.step(&p, i as f64 * 4.0).into_iter().flat_map(|e| [e].into_iter().chain(match e { NoteEvent::Near(k, _) if i % 2 == 0 => Some(NoteEvent::Soft(k)), NoteEvent::NoteOff { key } if i % 2 == 0 => Some(NoteEvent::Cut(key)), _ => None }));
            for e in steps.chain([NoteEvent::Expression(1.0 + 0.26 * s), NoteEvent::Brightness(0.5 + 0.35 * s)]) {
                slid += matches!(e, NoteEvent::Slide { .. }) as u32;
                take.event(e, i as u64 * 192);
                synth.event(e);
            }
            let (mut a, mut b) = ([0.0; 192], [0.0; 192]);
            synth.render(&mut a, &mut b);
            l.extend(a);
            r.extend(b);
        }
        assert!(slid > 5, "{slid} slides");
        let mut fin = take.finish(192_000);
        // As the song keeps them.
        for m in &mut fin.moves {
            let back = super::super::take::read(&super::super::take::line(m.0, m.1).unwrap()).unwrap();
            assert_eq!(*m, back);
            lines += matches!(m.1, NoteEvent::Bend { .. } | NoteEvent::Cut(_) | NoteEvent::Drop(_)) as u32;
            gentle += matches!(m.1, NoteEvent::Ease { .. }) as u32;
        }
        assert!(fin.moves.iter().any(|m| matches!(m.1, NoteEvent::Fade { .. })), "a bass line");
        assert!(fin.moves.iter().any(|m| matches!(m.1, NoteEvent::Soft(k) if k > 43)), "a step of the cascade with no accent");
        assert!(fin.moves.iter().any(|m| matches!(m.1, NoteEvent::Near(..))), "and the room each step keeps under the melody");
        assert!(fin.moves.iter().filter(|m| matches!(m.1, NoteEvent::Level { .. })).count() > 200, "and the balance");
        assert!(gentle > 4 && fin.moves.iter().filter(|m| m.1 == NoteEvent::Stop).count() == 2, "{gentle} gentle starts");
        assert!(lines > 300 && fin.moves.iter().filter(|m| matches!(m.1, NoteEvent::Drop(_))).count() == 4);
        let [x, y] = notes_to(&sound, &fin.notes, &fin.moves, rate, 192_000, 0, false, &TaskCtl::default()).unwrap();
        let off = l.iter().zip(&x).chain(r.iter().zip(&y)).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);

        assert!(off < 0.01 && l.iter().any(|v| v.abs() > 0.1), "off by {off}");
        crate::core::session::clear(&dir);
    }

    /// E2: the take began empty, the whole sound was missing until the next push.
    #[test]
    fn a_gamepad_take_started_under_a_lock_or_a_held_stick_contains_what_sounds() {
        use super::super::{pad::{self, Pad, Player}, take::NoteTake};
        let (rate, mut sound) = (48_000u32, Sound::default());
        for (k, v) in [("shape", 0.66), ("brightness", 0.5), ("sustain", 0.8), ("release", 150.0), ("echo", 0.0), ("reverb", 0.0), ("noise", 0.0)] {
            sound.set(params::index(k), v);
        }
        let rms = |x: &[f32]| (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
        for (lock, bent, run) in [(true, 0.0, false), (false, 1.0, false), (true, 0.0, true)] {
            let dir = crate::core::session::tests::dir("padlock");
            let (mut p, mut synth, mut take) = (Player::default(), Synth::new(rate), None);
            synth.jump_to(sound);
            let mut l = Vec::new();
            for i in 0..750u32 {
                let on = i >= 20 && (!lock || i < 60);
                let b = if lock && (40..44).contains(&i) { pad::L3 | pad::R3 } else if run && (100..104).contains(&i) { pad::X } else { 0 };
                if i == 250 {
                    let held = p.held();
                    assert!(held.iter().filter(|e| matches!(e, NoteEvent::NoteOn { .. })).count() >= 2, "{held:?}");
                    let mut t = NoteTake::begin(&dir, 1, 0, rate).unwrap();
                    held.into_iter().for_each(|e| t.event(e, 0));
                    take = Some(t);
                }
                let e = p.step(&Pad { left: (0.0, on as u8 as f32), right: (on as u8 as f32, 0.0), rt: bent, buttons: b, ..Default::default() }, i as f64 * 4.0);
                let hold = (!e.is_empty()).then_some(NoteEvent::Hold(true));
                for e in hold.into_iter().chain(e) {
                    synth.event(e);
                    if let Some(t) = &mut take {
                        t.event(e, (i - 250) as u64 * 192);
                    }
                }
                let (mut a, mut b) = ([0.0; 192], [0.0; 192]);
                synth.render(&mut a, &mut b);
                if i >= 250 {
                    l.extend(a);
                }
            }
            let fin = take.unwrap().finish(l.len() as u64);
            fin.discard();
            let [x, _] = notes_to(&sound, &fin.notes, &fin.moves, rate, l.len() as u64, 0, false, &TaskCtl::default()).unwrap();
            // The first window is the attack: what was held starts there.
            let worst = l.chunks(4800).zip(x.chunks(4800)).skip(1).map(|(a, b)| (rms(a) - rms(b)).abs()).fold(0.0, f32::max) / rms(&l);
            assert!(rms(&l) > 0.01 && worst < 0.2, "lock {lock} bent {bent} run {run}: {worst} of the level");
            crate::core::session::clear(&dir);
        }
    }

    #[test]
    fn notes_land_where_they_start() {
        let rate = 48_000;
        let sound = Sound::default();
        let n = |start, key| Note { start, len: 24_000, key, velocity: 100, bend: Default::default() };
        let [l, r] = notes(&sound, &[n(0, 60), n(48_000, 64)], rate, 12_000);
        assert_eq!((l.len(), r.len()), (48_000 + 24_000 + 12_000, 84_000));
        let rms = |x: &[f32]| (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
        assert!(rms(&l[2000..20_000]) > 0.01, "first note");
        assert!(rms(&l[40_000..47_000]) < rms(&l[2000..20_000]) * 0.2, "silence between notes (release has died)");
        assert!(rms(&l[50_000..68_000]) > 0.01, "second note");
    }
}

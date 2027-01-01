//! Edit operations. Each takes the current project and the index of the track it edits, and
//! returns a new project plus the edited track's timeline changes (for undo and for keeping the
//! playhead in place). Only block lists change; audio is never copied, except when a source must
//! be converted up to the project format (that converts every track).

use super::{
    err,
    instrument::{render, sung::VoiceSrc, Instrument, Note, NoteEvent, NoteSrc, TAIL_SECS},
    effects::{chain::{BlockFx, Chain, FxKey, Mix}, VoiceSet},
    model::{Block, Project, Source, SourceInfo, Track},
    resample::{self, scale},
    task::TaskCtl,
    Result,
};
use std::{collections::HashMap, ops::Range, sync::Arc};

/// Internal clipboard content: blocks with offsets relative to the clip start (gaps kept).
#[derive(Clone)]
pub struct Clip {
    pub rate: u32,
    pub channels: u16,
    pub blocks: Vec<Block>,
    pub len: u64,
    /// The tempo of the song it was copied from.
    pub tempo: Option<f32>,
}

impl Clip {
    /// A whole source as a clip, e.g. a freshly decoded file to insert at the playhead.
    pub fn from_source(source: Arc<Source>) -> Self {
        let len = source.len();
        Clip { rate: source.rate, channels: source.channels(), blocks: vec![Block { offset: 0, source, start: 0, len, fx: None, name: None }], len, tempo: None }
    }
}

/// `clips` one after the other as one: what lands as a whole (several files dropped together stay on one track). The best rate
/// and channels of them all; `None` with no clip.
pub fn chain(clips: Vec<Clip>, ctl: &TaskCtl) -> Result<Option<Clip>> {
    let (Some(rate), Some(channels)) = (clips.iter().map(|c| c.rate).max(), clips.iter().map(|c| c.channels).max()) else { return Ok(None) };
    let mut all = Clip { rate, channels, blocks: Vec::new(), len: 0, tempo: clips[0].tempo };
    let mut done = Converted::default();
    for c in clips {
        let mut blocks = convert_blocks(&c.blocks, c.rate, rate, channels, &mut done, ctl)?;
        blocks.iter_mut().for_each(|b| b.offset += all.len);
        all.len += scale(c.len, c.rate, rate);
        all.blocks.append(&mut blocks);
    }
    Ok(Some(all))
}

/// How the timeline moved, in order. Used to map positions (playhead) across an edit.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Change {
    Remove(Range<u64>),
    Insert { at: u64, len: u64 },
    Move { from: Range<u64>, to: u64 },
    Rate { from: u32, to: u32 },
}

pub struct Edit {
    pub project: Project,
    pub changes: Vec<Change>,
}

/// Where a position ends up after `changes`: it keeps its place in the audio, shifted by
/// removed/inserted audio; inside removed audio it goes to the cut point.
pub fn map_position(mut pos: u64, changes: &[Change]) -> u64 {
    for c in changes {
        pos = match c {
            Change::Remove(r) if pos >= r.end => pos - (r.end - r.start),
            Change::Remove(r) if pos >= r.start => r.start,
            Change::Insert { at, len } if pos >= *at => pos + len,
            Change::Move { from, to } if from.contains(&pos) => pos - from.start + to,
            Change::Rate { from, to } => scale(pos, *from, *to),
            _ => pos,
        }
    }
    pos
}

/// The changes that undo `changes`.
pub fn invert(changes: &[Change]) -> Vec<Change> {
    changes
        .iter()
        .rev()
        .map(|c| match c {
            Change::Remove(r) => Change::Insert { at: r.start, len: r.end - r.start },
            Change::Insert { at, len } => Change::Remove(*at..at + len),
            Change::Move { from, to } => Change::Move { from: *to..to + (from.end - from.start), to: from.start },
            Change::Rate { from, to } => Change::Rate { from: *to, to: *from },
        })
        .collect()
}

pub(super) fn clamp(p: &Project, t: usize, r: Range<u64>) -> Range<u64> {
    let len = p.tracks[t].len();
    let start = r.start.min(len);
    start..r.end.min(len).max(start)
}

/// Makes `pos` a block boundary.
pub(super) fn split(t: &mut Track, pos: u64) {
    if let Some(i) = t.blocks.iter().position(|b| b.offset < pos && pos < b.end()) {
        let b = t.blocks[i].clone();
        let k = pos - b.offset;
        t.blocks[i] = b.piece(b.offset, b.start, k, true, false);
        t.blocks.insert(i + 1, b.piece(pos, b.start + k, b.len - k, false, true));
    }
}

/// Makes one block of the two that touch at `pos` when they continue the same source. Only the seam of an edit is joined:
/// the cuts the user made elsewhere on the track stay.
pub(super) fn join(t: &mut Track, pos: u64) {
    let i = t.blocks.partition_point(|b| b.offset < pos);
    if i == 0 || i == t.blocks.len() {
        return;
    }
    let (l, b) = (&t.blocks[i - 1], &t.blocks[i]);
    if b.offset != pos || l.end() != pos || !Arc::ptr_eq(&l.source, &b.source) || l.start + l.len != b.start || !same_fx(l, b) {
        return;
    }
    let b = t.blocks.remove(i);
    let l = &mut t.blocks[i - 1];
    // Pieces of one block with effects: the left one's fade in and the right one's fade out are the whole block's.
    if let (Some(lf), Some(bf)) = (&l.fx, &b.fx)
        && !Arc::ptr_eq(lf, bf)
    {
        l.fx = Some(lf.with_mix(lf.mix.joined(&bf.mix)));
    }
    l.len += b.len;
}

/// Two touching pieces of one source continue each other only with the same effects (and no name of their own: a rename is one block's).
fn same_fx(a: &Block, b: &Block) -> bool {
    a.name == b.name
        && match (&a.fx, &b.fx) {
            (None, None) => true,
            (Some(x), Some(y)) => Arc::ptr_eq(x, y) || x.continues(y),
            _ => false,
        }
}

/// Cuts the blocks of tracks `ts` that `pos` falls inside (audio or notes): each becomes two, nothing moves.
/// `None` when `pos` is on no block's inside, so there is nothing to undo.
pub fn split_at(p: &Project, ts: &[usize], pos: u64) -> Option<Edit> {
    let mut project = p.clone();
    for &t in ts {
        if let Some(track) = project.tracks.get_mut(t) {
            split(track, pos);
        }
    }
    let cut = project.tracks.iter().zip(&p.tracks).any(|(a, b)| a.blocks.len() != b.blocks.len());
    cut.then_some(Edit { project, changes: vec![] })
}

pub fn copy(p: &Project, t: usize, r: Range<u64>) -> Clip {
    let r = clamp(p, t, r);
    let mut track = p.tracks[t].clone();
    split(&mut track, r.start);
    split(&mut track, r.end);
    let blocks = track
        .blocks
        .into_iter()
        .filter(|b| b.offset >= r.start && b.end() <= r.end)
        .map(|mut b| {
            b.offset -= r.start;
            b
        })
        .collect();
    Clip { rate: p.sample_rate, channels: p.channels, blocks, len: r.end - r.start, tempo: p.tempo }
}

/// Ripple delete: removes `r` (audio and gaps) and closes it up.
pub fn delete(p: &Project, t: usize, r: Range<u64>) -> Edit {
    let r = clamp(p, t, r);
    let mut project = p.clone();
    if r.is_empty() {
        return Edit { project, changes: vec![] };
    }
    remove(&mut project.tracks[t], &r);
    Edit { project, changes: vec![Change::Remove(r)] }
}

fn remove(t: &mut Track, r: &Range<u64>) {
    split(t, r.start);
    split(t, r.end);
    t.blocks.retain(|b| b.end() <= r.start || b.offset >= r.end);
    for b in t.blocks.iter_mut().filter(|b| b.offset >= r.end) {
        b.offset -= r.end - r.start;
    }
    join(t, r.start);
}

/// Ripple-deletes several sorted, non-overlapping ranges as one edit (e.g. found silences).
pub fn delete_many(p: &Project, t: usize, ranges: &[Range<u64>]) -> Edit {
    let mut project = p.clone();
    let mut changes = Vec::new();
    // From the last one back, so the earlier positions still hold.
    for r in ranges.iter().rev().map(|r| clamp(p, t, r.clone())).filter(|r| !r.is_empty()) {
        remove(&mut project.tracks[t], &r);
        changes.push(Change::Remove(r));
    }
    Edit { project, changes }
}

#[cfg(test)]
pub fn cut(p: &Project, t: usize, r: Range<u64>) -> (Edit, Clip) {
    (delete(p, t, r.clone()), copy(p, t, r))
}

/// What Cut and Copy put in the internal clipboard: one clip per track, with that track's distance from the first one.
pub type Clips = Vec<(usize, Clip)>;

/// `spans` (track, range; sorted) as one clip per track, each block at its time after the first frame of them all.
pub fn copy_spans(p: &Project, spans: &[(usize, Range<u64>)]) -> Clips {
    let spans: Vec<(usize, Range<u64>)> = spans.iter().map(|(t, r)| (*t, clamp(p, *t, r.clone()))).collect();
    let Some(from) = spans.iter().map(|s| s.1.start).min() else { return Vec::new() };
    let len = spans.iter().map(|s| s.1.end).max().unwrap_or(from) - from;
    let mut out: Clips = Vec::new();
    for (t, r) in &spans {
        let k = t - spans[0].0;
        let mut clip = Clip { len, ..copy(p, *t, r.clone()) };
        clip.blocks.iter_mut().for_each(|b| b.offset += r.start - from);
        match out.last_mut().filter(|c| c.0 == k) {
            Some((_, c)) => c.blocks.append(&mut clip.blocks),
            None => out.push((k, clip)),
        }
    }
    out
}

/// Keeps only `r`, moved to the start: a file made shorter (command line).
pub fn trim(p: &Project, t: usize, r: Range<u64>) -> Edit {
    let (r, len) = (clamp(p, t, r), p.tracks[t].len());
    let mut project = p.clone();
    project.tracks[t].blocks = copy(p, t, r.clone()).blocks;
    Edit { project, changes: [r.end..len, 0..r.start].into_iter().filter(|r| !r.is_empty()).map(Change::Remove).collect() }
}

/// Takes the blocks of `r` out; their place stays empty.
fn clear(t: &mut Track, r: &Range<u64>) {
    split(t, r.start);
    split(t, r.end);
    t.blocks.retain(|b| b.end() <= r.start || b.offset >= r.end);
}

fn is_free(t: &Track, r: &Range<u64>) -> bool {
    !t.blocks.iter().any(|b| b.offset < r.end && b.end() > r.start)
}

/// Delete and Cut: the blocks of `spans` (track, range) go and nothing else moves. A span with no block in it is a gap the user
/// picked: it closes, on its track only.
pub fn remove_spans(p: &Project, spans: &[(usize, Range<u64>)]) -> Edit {
    let mut project = p.clone();
    let mut spans: Vec<_> = spans.iter().map(|(t, r)| (*t, clamp(p, *t, r.clone()))).filter(|(_, r)| !r.is_empty()).collect();
    // From the last one back, so a gap that closes does not move the spans still to do.
    spans.sort_by_key(|(_, r)| std::cmp::Reverse(r.start));
    for (t, r) in &spans {
        let track = &mut project.tracks[*t];
        if is_free(track, r) { remove(track, r) } else { clear(track, r) }
    }
    Edit { project, changes: vec![] }
}

/// Keeps, on each track of `spans`, only what is between its first and last selected frame, where it is.
pub fn trim_spans(p: &Project, spans: &[(usize, Range<u64>)]) -> Edit {
    let mut keep: Vec<(usize, Range<u64>)> = Vec::new();
    for (t, r) in spans.iter().map(|(t, r)| (*t, clamp(p, *t, r.clone()))) {
        match keep.iter_mut().find(|k| k.0 == t) {
            Some((_, k)) => *k = k.start.min(r.start)..k.end.max(r.end),
            None => keep.push((t, r)),
        }
    }
    let mut project = p.clone();
    for (t, r) in keep {
        clear(&mut project.tracks[t], &(0..r.start));
        clear(&mut project.tracks[t], &(r.end..p.tracks[t].len()));
    }
    Edit { project, changes: vec![] }
}

/// THE rule for whatever lands on a track (a take, a paste, a copy, a moved block, a file): nothing there is overwritten and nothing is
/// pushed. With room for all of `blocks` on track `t` they go there; else on a new track right under it, with its sound and settings. A
/// ring-out takes no room: it stops at the next block. They are not merged with what they touch (see `join`). Returns the track they are on.
fn land(p: &mut Project, t: usize, blocks: Vec<Block>) -> usize {
    let mut lane = t;
    if !blocks.iter().all(|b| has_room(&p.tracks[t], b)) {
        lane = t + 1;
        let old = &p.tracks[t];
        // "Track 1" makes "Track 2", "Keys" makes "Keys 1".
        let base = old.name.trim_end_matches(|c: char| c.is_ascii_digit()).trim_end();
        let new = like(old, free_name(p, if base.is_empty() { "Track" } else { base }));
        p.tracks.insert(lane, new);
    }
    let on = &mut p.tracks[lane].blocks;
    for mut b in blocks {
        let i = on.partition_point(|x| x.offset < b.offset);
        if let Some(x) = on[..i].last_mut() {
            x.len = x.len.min(b.offset - x.offset);
        }
        if let Some(x) = on.get(i) {
            b.len = b.len.min(x.offset - b.offset);
        }
        on.insert(i, b);
    }
    lane
}

fn has_room(t: &Track, b: &Block) -> bool {
    !t.blocks.iter().any(|x| x.offset < b.keys_end() && x.keys_end() > b.offset)
}

/// Lands `clip` on track `t` at `pos` (see `land`). Raises the project format if the
/// clip is better (converting existing sources up), converts the clip up if it is worse. A playhead at `pos` goes to where the clip ends.
pub fn insert(p: &Project, t: usize, pos: u64, clip: &Clip, ctl: &TaskCtl) -> Result<Edit> {
    insert_sharing(p, t, pos, clip, &mut Converted::default(), ctl)
}

fn insert_sharing(p: &Project, t: usize, pos: u64, clip: &Clip, done: &mut Converted, ctl: &TaskCtl) -> Result<Edit> {
    let rate = p.sample_rate.max(clip.rate);
    let channels = p.channels.max(clip.channels);
    let mut project = p.clone();
    let mut changes = Vec::new();
    let mut pos = pos;
    if (rate, channels) != (p.sample_rate, p.channels) {
        for track in &mut project.tracks {
            track.blocks = convert_blocks(&track.blocks, p.sample_rate, rate, channels, done, ctl)?;
        }
        if p.sample_rate != 0 && p.sample_rate != rate {
            changes.push(Change::Rate { from: p.sample_rate, to: rate });
            pos = scale(pos, p.sample_rate, rate);
        }
        project.sample_rate = rate;
        project.channels = channels;
    }
    let mut blocks = convert_blocks(&clip.blocks, clip.rate, rate, channels, done, ctl)?;
    blocks.iter_mut().for_each(|b| b.offset += pos);
    // A Pump that followed the song it comes from follows this one.
    if let (Some(was), Some(now)) = (clip.tempo, p.tempo) {
        for f in blocks.iter_mut().filter_map(|b| b.fx.as_mut()).filter(|f| f.chain.get("pump").is_some_and(|s| s.values.get(1) == Some(&was))) {
            Arc::make_mut(f).chain.turn("pump", 1, now);
        }
    }
    let len = scale(clip.len, clip.rate, rate);
    let lane = land(&mut project, t, blocks);
    join(&mut project.tracks[lane], pos);
    join(&mut project.tracks[lane], pos + len);
    changes.push(step(pos, pos + len));
    Ok(Edit { project, changes })
}

/// The playhead, when it is right at `from`, goes to `to`. Nothing else moves.
fn step(from: u64, to: u64) -> Change {
    Change::Move { from: from..from + 1, to }
}

/// Is `c` about the playhead only (see `step`)?
pub fn is_step(c: &Change) -> bool {
    matches!(c, Change::Move { from, .. } if from.end - from.start == 1)
}

/// A finished take of notes on track `t` (see `land`), starting at `at`: a note source of `take_len` frames
/// plus room for the sound's tail, rendered now, and one block over it that lasts until the render falls
/// under -60 dB (dragging its end edge shows more of the room). `notes` start at the take's start; `id` is the take's.
/// The playhead goes to where the keys ended. One edit.
#[allow(clippy::too_many_arguments)] // a finished take is these things; a struct for one caller would only move them
pub fn add_note_take(p: &Project, t: usize, at: u64, take_len: u64, id: u64, notes: Vec<Note>, moves: Vec<(u64, NoteEvent)>, voice: Option<Arc<VoiceSrc>>, ahead: &render::Ahead, name: &str, ctl: &TaskCtl) -> Result<Edit> {
    let Some(ins) = p.tracks.get(t).map(|t| &t.instrument) else { return err("The track of this take is gone.") };
    let (rate, channels) = (p.sample_rate, p.channels);
    let info = SourceInfo { name: name.into(), codec: "notes".into(), lossless: true, ..Default::default() };
    let mut source = Source::note(rate, channels, take_len + rate as u64 * TAIL_SECS, info, NoteSrc { notes, moves: moves.into(), sound: ins.sound, voice, stand_in: false, frozen: None });
    source.id = id; // the recovery file's id: a take already in the song is recognised after a crash
    let source = Arc::new(render::render_on(&source, ahead, ctl)?);
    let len = take_len.max(render::audible_end(&source.data)).min(source.len()).max(1);
    let block = Block { offset: at, source, start: 0, len, fx: None, name: None };
    let changes = vec![step(at, block.keys_end())];
    let mut project = p.clone();
    land(&mut project, t, vec![block]);
    Ok(Edit { project, changes })
}

/// A voice take (`audio`, recorded from the microphone) at `at` on track `t` (see `land`). Its block starts with Denoise on
/// (visible and removable in the right panel). One edit.
pub fn add_voice_take(p: &Project, t: usize, at: u64, mut audio: Source, name: &str, ctl: &TaskCtl) -> Result<Edit> {
    audio.info.name = name.into();
    let mut e = insert(p, t, at, &Clip::from_source(Arc::new(audio)), ctl)?;
    let lane = t + e.project.tracks.len() - p.tracks.len();
    let at = scale(at, p.sample_rate.max(1), e.project.sample_rate.max(1));
    if let Some(i) = e.project.tracks[lane].blocks.iter().position(|b| b.offset == at)
        && let Some(fx) = set_fx(&e.project, &[(lane, i)], |f| f.chain.set("denoise", vec![100.0]))
    {
        e.project = fx.project;
    }
    // The voice setting is the track's: a new voice track starts at Natural, an existing one keeps its own. Its first take gives it the song's key.
    let first = p.tracks[t].blocks.iter().all(|b| b.dry().notes.is_some());
    let key = p.key.and_then(render::major_key);
    let voice = e.project.tracks[lane].voice.get_or_insert_with(VoiceSet::natural);
    if first {
        voice.tonic = key;
    }
    Ok(e)
}

/// The sung takes in `ids` (source ids) on track `t` with their notes derived again at `tune`,
/// rendered with the track's sound. One edit.
pub fn set_feel(p: &Project, t: usize, ids: &[u64], tune: u8, ctl: &TaskCtl) -> Result<Edit> {
    let Some(sound) = p.tracks.get(t).map(|t| t.instrument.sound) else { return err("This track is gone.") };
    let mut project = p.clone();
    for (n, id) in ids.iter().enumerate() {
        ctl.set_part(n, ids.len());
        let Some(old) = project.tracks[t].blocks.iter().find(|b| b.dry().id == *id).map(|b| b.dry().clone()) else { continue };
        let Some(voice) = old.notes.as_ref().and_then(|n| n.voice.as_ref()) else { continue };
        let voice = voice.with_tune(tune);
        let notes = voice.notes(old.rate);
        let new = Source::note(old.rate, old.channels(), old.len(), old.info.clone(), NoteSrc { notes, moves: Arc::default(), sound, voice: Some(voice), stand_in: false, frozen: None });
        let new = Arc::new(render::render_source(&new, ctl)?);
        project.tracks[t].swap_source(*id, &new);
    }
    Ok(Edit { project, changes: vec![] })
}

/// Makes the blocks of notes in `picks` (track, block) sound: a wave that keeps the sound it has now, with the notes inside. The other blocks
/// stay as they are; `None` when there is no block of notes. One edit.
pub fn to_sound(p: &Project, picks: &[(usize, usize)]) -> Option<Edit> {
    recast(p, picks, Block::notes, |t, n| {
        let ins = &p.tracks[t].instrument;
        NoteSrc { sound: ins.sound, frozen: Some(ins.preset.as_str().into()), ..n.clone() }
    })
}

/// Gives the notes back to the blocks in `picks` that were made sound: what the block shows of its take, its effects kept (a reversed or faster
/// piece stays so). They play their track's instrument; a track that has none in use takes the one its first block had. `None` when no block has
/// notes inside. One edit.
pub fn to_notes(p: &Project, picks: &[(usize, usize)]) -> Option<Edit> {
    let mut e = recast(p, picks, Block::frozen, |_, n| NoteSrc { frozen: None, ..n.clone() })?;
    for (t, old) in e.project.tracks.iter_mut().zip(&p.tracks) {
        let in_use = old.blocks.iter().any(|b| b.notes().is_some()) || old.instrument.sound.sample() > 0 || old.voice.is_some_and(|v| v.plays_instrument());
        let back = old.blocks.iter().zip(&t.blocks).find_map(|(o, b)| o.frozen().filter(|_| b.notes().is_some()));
        if let Some(n) = back.filter(|_| !in_use) {
            t.instrument = Instrument { preset: n.frozen.as_deref().unwrap_or_default().into(), sound: n.sound };
        }
    }
    Some(e)
}

/// Gives each block of `picks` whose take `of` finds a source of its own with the take `f` makes of it (the pieces of one take in `picks` share it).
fn recast(p: &Project, picks: &[(usize, usize)], of: fn(&Block) -> Option<&Arc<NoteSrc>>, f: impl Fn(usize, &NoteSrc) -> NoteSrc) -> Option<Edit> {
    let mut project = p.clone();
    let mut made: HashMap<(usize, u64), Arc<Source>> = HashMap::new();
    for &(t, i) in picks {
        let Some(b) = project.tracks.get_mut(t).and_then(|t| t.blocks.get_mut(i)) else { continue };
        let Some(n) = of(b) else { continue };
        let old = b.dry().clone();
        let new = made.entry((t, old.id)).or_insert_with(|| {
            let new = f(t, n);
            // A sound that has just changed is not in the audio yet: it renders.
            Arc::new(if new.sound == n.sound { old.with_notes(new) } else { Source::note(old.rate, old.channels(), old.len(), old.info.clone(), new) })
        });
        if b.source.id == old.id {
            b.source = new.clone();
        }
        if let Some(fx) = &mut b.fx {
            Arc::make_mut(fx).dry = new.clone();
        }
    }
    (!made.is_empty()).then_some(Edit { project, changes: vec![] })
}

/// Changes the effects of the blocks `picks` (track, block) with `f`, which gets the block's effects (new, empty ones for a plain block).
/// Their sound is made again in the background (see `render::refresh`). `None` when nothing changes. One edit.
pub fn set_fx(p: &Project, picks: &[(usize, usize)], f: impl Fn(&mut BlockFx)) -> Option<Edit> {
    let mut project = p.clone();
    let mut changed = false;
    for &(t, i) in picks {
        let b = project.tracks.get_mut(t)?.blocks.get_mut(i)?;
        let mut fx = b.fx.as_deref().cloned().unwrap_or_else(|| BlockFx { chain: Chain::default(), mix: Mix::default(), dry: b.source.clone(), dry_start: b.start, dry_len: b.len });
        f(&mut fx);
        // No effect left and nothing to take back from a cache: a plain block again.
        let next = (!(fx.is_empty() && b.source.fx_key.is_none())).then(|| Arc::new(fx));
        changed |= match (&b.fx, &next) {
            (None, None) => false,
            (Some(a), Some(n)) => a.chain != n.chain || a.mix != n.mix,
            _ => true,
        };
        b.fx = next;
    }
    changed.then_some(Edit { project, changes: vec![] })
}

/// Gives block `idx` of track `t` a name of its own (`None`: the source's again). `None` when the name does not change.
pub fn rename_block(p: &Project, t: usize, idx: usize, name: Option<&str>) -> Option<Edit> {
    let name = name.map(str::trim).filter(|n| !n.is_empty()).map(Arc::<str>::from);
    let mut project = p.clone();
    let b = project.tracks.get_mut(t)?.blocks.get_mut(idx)?;
    if b.name == name {
        return None;
    }
    b.name = name;
    Some(Edit { project, changes: vec![] })
}

/// Paste: `clips` land at `at`, from track `t` down (see `land`; tracks are added when there are not enough). One edit.
pub fn paste(p: &Project, t: usize, at: u64, clips: &Clips, ctl: &TaskCtl) -> Result<Edit> {
    let (mut at, mut e) = (at, Edit { project: p.clone(), changes: vec![] });
    while clips.iter().any(|(k, _)| t + k >= e.project.tracks.len()) {
        let name = free_name(&e.project, "Track");
        e.project.tracks.push(Track::new(name, Vec::new()));
    }
    let mut done = Converted::default();
    // From the last one up: a track made for one does not move the tracks still to do.
    for (k, clip) in clips.iter().rev() {
        let before = e.project.sample_rate;
        let ins = insert_sharing(&e.project, t + k, at, clip, &mut done, ctl)?;
        at = if before == 0 { at } else { scale(at, before, ins.project.sample_rate) };
        e.project = ins.project;
        // They all have one length: the playhead steps once.
        e.changes.retain(|c| !is_step(c));
        e.changes.extend(ins.changes);
    }
    Ok(e)
}

/// Shortest a block can be trimmed to: 5 ms.
fn min_trim(p: &Project) -> u64 {
    (p.sample_rate as u64 / 200).max(1)
}

/// Moves one edge of block `idx` to frame `to`: the block is a window on its source, so the left
/// edge moves the offset and the source start together, the right edge only the end. It stops at
/// the source's ends, at the neighbouring blocks and at a minimum length. Nothing else moves.
/// `None` when the block would not change.
pub fn trim_block(p: &Project, t: usize, idx: usize, left: bool, to: u64) -> Option<Edit> {
    let mut project = p.clone();
    let min = min_trim(p);
    let tr = project.tracks.get_mut(t)?;
    let b = tr.blocks.get(idx)?.clone();
    let min = min.min(b.len);
    let before = (b.offset, b.start, b.len);
    if left {
        let back = b.start.saturating_sub(b.window().0);
        let lo = (if idx > 0 { tr.blocks[idx - 1].end() } else { 0 }).max(b.offset.saturating_sub(back));
        let to = to.clamp(lo, b.end() - min);
        tr.blocks[idx] = b.piece(to, b.start + to - b.offset, b.end() - to, true, true);
    } else {
        let hi = tr.blocks.get(idx + 1).map_or(u64::MAX, |n| n.offset).min(b.offset + b.window().1.saturating_sub(b.start));
        tr.blocks[idx].len = to.clamp(b.offset + min, hi.max(b.offset + min)) - b.offset;
    }
    let a = &tr.blocks[idx];
    ((a.offset, a.start, a.len) != before).then_some(Edit { project, changes: vec![] })
}

/// Where blocks landed: the id of the track and their range on it, in the order of the tracks, then of time.
pub type Landed = Vec<(u64, Range<u64>)>;

/// Moves (`copy`: copies) the blocks `picks` (track, block index) together by `delta` frames (never before 0), on their own
/// tracks (see `land`; stopped by `nudge`). They are not merged where they touch: the cuts between them stay. One edit; `None` if nothing moves.
pub fn move_blocks(p: &Project, picks: &[(usize, usize)], delta: i64, copy: bool) -> Option<(Edit, Landed)> {
    move_group(p, picks, 0, delta, copy)
}

/// `move_blocks`, and up or down by `lanes` tracks, the same for all of them (they must stay on the song's tracks).
pub fn move_group(p: &Project, picks: &[(usize, usize)], lanes: i64, delta: i64, copy: bool) -> Option<(Edit, Landed)> {
    let on_track = |t: usize| usize::try_from(t as i64 + lanes).is_ok_and(|t| t < p.tracks.len());
    if !picks.iter().all(|x| on_track(x.0)) {
        return None;
    }
    place(p, picks, lanes, false, delta, copy)
}

/// Moves (`copy`: copies) block `idx` of track `from` to frame `to` of track `dest`, as `move_blocks`. The source track keeps a gap.
pub fn move_block_to(p: &Project, from: usize, idx: usize, dest: usize, to: u64, copy: bool) -> Option<(Edit, Landed)> {
    let b = p.tracks.get(from)?.blocks.get(idx)?;
    p.tracks.get(dest)?;
    place(p, &[(from, idx)], dest as i64 - from as i64, true, to as i64 - b.offset as i64, copy)
}

/// `alone`: one block, which is merged with what it touches.
fn place(p: &Project, picks: &[(usize, usize)], lanes: i64, alone: bool, delta: i64, copy: bool) -> Option<(Edit, Landed)> {
    let first = picks.iter().map(|&(t, i)| p.tracks[t].blocks[i].offset).min()?;
    let mut delta = delta.max(-(first as i64));
    let still = |delta: i64| delta == 0 && lanes == 0;
    if still(delta) {
        return None;
    }
    let mut project = p.clone();
    let mut picks = picks.to_vec();
    picks.sort_unstable();
    let at = |b: &Block, by: i64| (b.offset as i64 + by) as u64;
    let mut moved: Vec<(usize, Block)> = picks.iter().map(|&(t, i)| ((t as i64 + lanes) as usize, &p.tracks[t].blocks[i])).map(|(t, b)| (t, Block { offset: at(b, delta), ..b.clone() })).collect();
    if !copy {
        for &(t, i) in picks.iter().rev() {
            project.tracks[t].blocks.remove(i);
        }
    }
    let by = nudge(&project, &moved);
    delta += by;
    if !copy && still(delta) {
        return None;
    }
    moved.iter_mut().for_each(|(_, b)| b.offset = at(b, by));
    let mut landed = Landed::new();
    // From the last track up: a track made for some blocks does not move the tracks still to do.
    for on in moved.chunk_by(|a, b| a.0 == b.0).rev() {
        let lane = land(&mut project, on[0].0, on.iter().map(|x| x.1.clone()).collect());
        let track = &project.tracks[lane];
        landed.splice(0..0, track.blocks.iter().filter(|b| on.iter().any(|x| x.1.offset == b.offset)).map(|b| (track.id, b.offset..b.end())));
    }
    let mut changes = vec![];
    if alone {
        let d = moved[0].0;
        let (id, r) = &landed[0];
        let lane = project.track_index(*id)?;
        join(&mut project.tracks[lane], r.start);
        join(&mut project.tracks[lane], r.end);
        // Same track: the block's own span moves (the playhead follows); another track, or a copy, shifts nothing in time.
        if !copy && picks[0].0 == d && lane == d {
            let b = &p.tracks[d].blocks[picks[0].1];
            changes.push(Change::Move { from: b.offset..b.end(), to: r.start });
        }
    }
    Some((Edit { project, changes }, landed))
}

/// A block put a little over its neighbour by hand stops against its edge: how far `moved` (track, block) shift together, at most half of
/// the shorter of the two blocks, to have room without a new track. 0 when they have it, or when they are too far over.
fn nudge(p: &Project, moved: &[(usize, Block)]) -> i64 {
    let fits = |by: i64| moved.iter().all(|(t, b)| b.offset as i64 + by >= 0 && has_room(&p.tracks[*t], &Block { offset: (b.offset as i64 + by) as u64, ..b.clone() }));
    if fits(0) {
        return 0;
    }
    let pairs = moved.iter().flat_map(|(t, b)| p.tracks[*t].blocks.iter().filter(|x| x.offset < b.end() && x.end() > b.offset).map(move |x| (b, x)));
    let edges = pairs.flat_map(|(b, x)| {
        let most = (b.len.min(x.len) / 2) as i64;
        [x.end() as i64 - b.offset as i64, x.offset as i64 - b.end() as i64].into_iter().filter(move |by| by.abs() <= most)
    });
    edges.filter(|by| fits(*by)).min_by_key(|by| by.abs()).unwrap_or(0)
}

/// Moves (or, with `copy`, copies) the blocks `picks` (track, block index) into new tracks at the bottom, one per track they come
/// from (blocks that play together would cover each other in one) and with its sound, volume, pan and voice, shifted by `delta`
/// frames (never before 0). They are not merged. One edit and the delta used.
pub fn to_new_track(p: &Project, picks: &[(usize, usize)], delta: i64, copy: bool) -> Option<(Edit, i64)> {
    let first = picks.iter().map(|&(t, i)| p.tracks[t].blocks[i].offset).min()?;
    let delta = delta.max(-(first as i64));
    let mut project = p.clone();
    let mut picks = picks.to_vec();
    picks.sort_unstable();
    for from in picks.chunk_by(|a, b| a.0 == b.0) {
        let old = &p.tracks[from[0].0];
        let mut fresh = like(old, free_name(&project, "Track"));
        for &(_, i) in from {
            let b = old.blocks[i].clone();
            fresh.blocks.push(Block { offset: (b.offset as i64 + delta) as u64, ..b });
        }
        project.tracks.push(fresh);
    }
    if !copy {
        for (t, i) in picks.into_iter().rev() {
            project.tracks[t].blocks.remove(i);
        }
    }
    Some((Edit { project, changes: vec![] }, delta))
}

/// An empty track called `name` that sounds like `t`.
fn like(t: &Track, name: String) -> Track {
    Track { instrument: t.instrument.clone(), volume_db: t.volume_db, pan: t.pan, voice: t.voice, fx: t.fx.clone(), ..Track::new(name, Vec::new()) }
}

/// `clip` as a new track `name` at the bottom, starting at `pos` (an import, a take). One edit.
pub fn insert_as_track(p: &Project, pos: u64, clip: &Clip, name: &str, ctl: &TaskCtl) -> Result<Edit> {
    let mut with = p.clone();
    with.tracks.push(Track::new(name, Vec::new()));
    let e = insert(&with, with.tracks.len() - 1, pos, clip, ctl)?;
    // Only a format change moves the other tracks' audio; the new track itself shifts nothing.
    Ok(Edit { changes: e.changes.into_iter().filter(|c| matches!(c, Change::Rate { .. })).collect(), ..e })
}

/// "`base` N" with the first N no track has.
pub fn free_name(p: &Project, base: &str) -> String {
    (1..).map(|n| format!("{base} {n}")).find(|s| !p.tracks.iter().any(|t| &t.name == s)).unwrap_or_default()
}

/// A new empty track at index `at`, named "Track N" (the first N not taken).
pub fn add_track(p: &Project, at: usize) -> Edit {
    let mut project = p.clone();
    project.tracks.insert(at.min(p.tracks.len()), Track::new(free_name(p, "Track"), Vec::new()));
    Edit { project, changes: vec![] }
}

/// A copy of track `t` right below it (same blocks and settings, sources shared).
pub fn duplicate_track(p: &Project, t: usize) -> Edit {
    let mut project = p.clone();
    let copy = Track { id: super::model::next_id(), name: format!("{} copy", p.tracks[t].name), color: None, ..p.tracks[t].clone() };
    project.tracks.insert(t + 1, copy);
    Edit { project, changes: vec![] }
}

/// Removes track `t`; the last track is reset to a new empty one instead (same id).
pub fn delete_track(p: &Project, t: usize) -> Edit {
    let mut project = p.clone();
    if project.tracks.len() > 1 {
        project.tracks.remove(t);
    } else {
        project.tracks[0] = Track { id: p.tracks[0].id, ..Track::new("Track 1", Vec::new()) };
    }
    Edit { project, changes: vec![] }
}

/// Moves track `from` to index `to` (counted after it is taken out).
pub fn move_track(p: &Project, from: usize, to: usize) -> Edit {
    let mut project = p.clone();
    let t = project.tracks.remove(from);
    project.tracks.insert(to.min(project.tracks.len()), t);
    Edit { project, changes: vec![] }
}

/// The sources (old, new) and effects caches (old id, new) a format change already made: shared by every track, so a sound used
/// on several is converted once.
#[derive(Default)]
struct Converted {
    sources: Vec<(Arc<Source>, Arc<Source>)>,
    caches: Vec<(u64, Arc<Source>)>,
}

/// Re-expresses blocks at `rate`/`channels`, converting each distinct source once. A block with effects keeps its place: its
/// audio under the effects is converted and its cache becomes an empty one with the same chain, made again at the new rate
/// (a cache is never converted itself: the chain would run twice).
fn convert_blocks(blocks: &[Block], from: u32, rate: u32, channels: u16, done: &mut Converted, ctl: &TaskCtl) -> Result<Vec<Block>> {
    let Converted { sources, caches } = done;
    let mut convert = |s: &Arc<Source>| -> Result<Arc<Source>> {
        if let Some((_, new)) = sources.iter().find(|(old, _)| Arc::ptr_eq(old, s)) {
            return Ok(new.clone());
        }
        let new = if s.rate == rate && s.channels() == channels { s.clone() } else { Arc::new(resample::convert(s, rate, channels, ctl)?) };
        sources.push((s.clone(), new.clone()));
        Ok(new)
    };
    let mut out = Vec::with_capacity(blocks.len());
    for b in blocks {
        let mut fx = None;
        if let Some(f) = &b.fx {
            let dry = convert(&f.dry)?;
            let dry_start = scale(f.dry_start, from, rate);
            let dry_len = scale(f.dry_start + f.dry_len, from, rate) - dry_start;
            // Fades are lengths in frames: they keep their length in time.
            let mut mix = f.mix.clone();
            mix.within = mix.within.map(|(b, a)| (scale(b, from, rate), scale(a, from, rate)));
            for s in [&mut mix.fade_in, &mut mix.fade_out].into_iter().flatten() {
                s.value = scale(s.value, from, rate);
            }
            // The clicks it repairs are places in that audio. A new rate spreads a click over a few frames more.
            let mut chain = f.chain.clone();
            let spread = if rate == from { 0 } else { 4 };
            chain.0.iter_mut().flat_map(|s| &mut s.clicks).for_each(|c| *c = (scale(c.0.saturating_sub(spread), from, rate), scale(c.1 + spread, from, rate)));
            fx = Some(Arc::new(BlockFx { chain, dry: dry.clone(), dry_start, dry_len, mix }));
        }
        let src = match (&b.source.fx_key, &fx) {
            (Some(k), Some(f)) => match caches.iter().find(|(id, _)| *id == b.source.id) {
                Some((_, c)) => c.clone(),
                None => {
                    let key = FxKey { dry_id: f.dry.id, dry_start: f.dry_start, dry_len: f.dry_len, chain: f.chain.active(), voice: k.voice.clone() };
                    let c = Arc::new(Source::unloaded_cache(super::model::next_id(), rate, channels, scale(b.source.len(), from, rate), b.source.info.clone(), key));
                    caches.push((b.source.id, c.clone()));
                    c
                }
            },
            _ => convert(&b.source)?,
        };
        // The length comes from where the block ends in the song: rounded on its own, two touching blocks could overlap by a frame.
        let offset = scale(b.offset, from, rate);
        let len = (scale(b.end(), from, rate) - offset).min(src.len());
        let start = scale(b.start, from, rate).min(src.len() - len);
        out.push(Block { offset, source: src, start, len, fx, name: b.name.clone() });
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::core::{model::SourceInfo, render::render};

    pub fn ramp(rate: u32, channels: usize, n: usize) -> Arc<Source> {
        let data = (0..channels).map(|c| (0..n).map(|i| ((i + c * 7) % 1000) as f32 / 1000.0).collect()).collect();
        Arc::new(Source::new(rate, data, SourceInfo { name: "ramp".into(), ..Default::default() }))
    }

    /// (offset, start, len) of each block.
    pub fn layout(p: &Project) -> Vec<(u64, u64, u64)> {
        p.tracks[0].blocks.iter().map(|b| (b.offset, b.start, b.len)).collect()
    }

    #[test]
    fn a_pasted_pump_goes_with_the_song_it_lands_in_and_one_of_its_own_tempo_keeps_it() {
        let song = |tempo: f32, pump: f32| {
            let p = Project { tempo: Some(tempo), ..Project::from_source(ramp(48_000, 2, 10_000)) };
            set_fx(&p, &[(0, 0)], |f| f.chain.set("pump", vec![60.0, pump])).unwrap().project
        };
        for (from, pump, now) in [(90.0, 90.0, 120.0), (90.0, 96.0, 96.0), (120.0, 96.0, 96.0)] {
            let clip = copy(&song(from, pump), 0, 0..10_000);
            let p = insert(&song(120.0, 120.0), 0, 10_000, &clip, &TaskCtl::default()).unwrap().project;
            assert_eq!(p.tracks[0].blocks[1].fx.as_ref().unwrap().chain.get("pump").unwrap().values, [60.0, now], "{pump} from a song at {from}");
        }
    }

    #[test]
    fn edits_stay_in_their_track_and_tracks_move() {
        let mut p = Project::from_source(ramp(48_000, 2, 10_000));
        p.tracks.push(Track { id: crate::core::model::next_id(), name: "B".into(), ..p.tracks[0].clone() });
        let (e, clip) = cut(&p, 1, 2000..5000);
        assert_eq!((e.project.tracks[0].len(), e.project.tracks[1].len()), (10_000, 7000));
        assert_eq!(layout(&e.project), layout(&p), "track 0 untouched");
        // A new track shifts nothing: no change for the playhead to follow.
        let e = insert_as_track(&e.project, 500, &clip, "Take 1", &TaskCtl::default()).unwrap();
        assert!(e.changes.is_empty());
        let t = &e.project.tracks[2];
        assert_eq!((t.name.as_str(), t.blocks[0].offset, t.len()), ("Take 1", 500, 3500));
        assert_eq!(free_name(&e.project, "Take"), "Take 2");
        let names = |p: &Project| p.tracks.iter().map(|t| t.name.clone()).collect::<Vec<_>>();
        let p = add_track(&e.project, 0).project;
        assert_eq!(names(&p), ["Track 1", "ramp", "B", "Take 1"]);
        let p = duplicate_track(&p, 2).project;
        assert_eq!(names(&p), ["Track 1", "ramp", "B", "B copy", "Take 1"]);
        assert_ne!(p.tracks[2].id, p.tracks[3].id);
        let p = move_track(&p, 4, 0).project;
        assert_eq!(names(&p), ["Take 1", "Track 1", "ramp", "B", "B copy"]);
        let p = move_track(&p, 0, 4).project;
        assert_eq!(names(&p), ["Track 1", "ramp", "B", "B copy", "Take 1"]);
        let p = delete_track(&p, 1).project;
        assert_eq!(names(&p), ["Track 1", "B", "B copy", "Take 1"]);
        // The last track is reset, never removed.
        let one = Project::from_source(ramp(48_000, 1, 100));
        let e = delete_track(&one, 0);
        assert_eq!((e.project.tracks.len(), e.project.len()), (1, 0));
    }

    #[test]
    fn cut_then_paste_back_is_exact() {
        let p = Project::from_source(ramp(48_000, 2, 10_000));
        let clip = copy(&p, 0, 2000..5000);
        let hole = remove_spans(&p, &[(0, 2000..5000)]).project;
        let back = insert(&hole, 0, 2000, &clip, &TaskCtl::default()).unwrap();
        assert_eq!(layout(&back.project), vec![(0, 0, 10_000)]);
        assert_eq!(render(&back.project, 0..10_000), render(&p, 0..10_000));
    }

    #[test]
    fn tracks_all_have_a_sound_and_the_last_one_stays() {
        use crate::core::{editor::Editor, instrument::Sound};
        let p = Project::from_source(ramp(48_000, 1, 1000));
        let a = add_track(&p, 1).project;
        let b = add_track(&a, 2).project;
        assert_eq!((a.tracks[1].name.as_str(), b.tracks[2].name.as_str()), ("Track 1", "Track 2"));
        assert_eq!(b.tracks[2].instrument.preset, "Soft piano", "a new track plays the first factory preset");
        assert_eq!(b.len(), 1000, "a track with no blocks has no length");
        // Adding and removing are undo steps.
        let mut ed = Editor::new(p, None);
        ed.apply(add_track(ed.project(), 1)).unwrap();
        let removed = delete_track(ed.project(), 1);
        ed.apply(removed).unwrap();
        assert_eq!(ed.project().tracks.len(), 1);
        ed.undo().unwrap();
        assert_eq!(ed.project().tracks.len(), 2);
        // The last track of a song is never removed: it becomes a brand-new one.
        let only = Project { sample_rate: 48_000, channels: 2, tracks: vec![Track::new_instrument("Keys", "Organ", Sound::default())], ..Default::default() };
        let left = delete_track(&only, 0).project;
        let (old, new) = (&only.tracks[0], &left.tracks[0]);
        assert!(left.tracks.len() == 1 && new.id == old.id && new.name == "Track 1" && new.instrument.preset == Track::new("x", vec![]).instrument.preset);
    }

    #[test]
    fn split_at_cuts_the_blocks_under_the_playhead_on_the_chosen_tracks_in_one_step() {
        use crate::core::editor::Editor;
        let mut p = Project::from_source(ramp(48_000, 1, 10_000));
        p.tracks.push(Track::new("B", vec![Block { offset: 500, source: p.tracks[0].blocks[0].source.clone(), start: 0, len: 4000, fx: None, name: None }]));
        let one = split_at(&p, &[1], 1000).unwrap().project;
        assert_eq!((layout_of(&one, 0), layout_of(&one, 1)), (vec![(0, 0, 10_000)], vec![(500, 0, 500), (1000, 500, 3500)]));
        let all = split_at(&p, &[0, 1], 1000).unwrap().project;
        assert_eq!((layout_of(&all, 0).len(), layout_of(&all, 1).len()), (2, 2));
        // On a block edge or in a gap nothing is cut: no step either.
        assert!(split_at(&p, &[0, 1], 0).is_none() && split_at(&p, &[0, 1], 20_000).is_none());
        let mut ed = Editor::new(p, None);
        ed.apply(split_at(ed.project(), &[0, 1], 1000).unwrap()).unwrap();
        ed.undo().unwrap();
        assert!(ed.project().tracks.iter().all(|t| t.blocks.len() == 1));
    }

    fn layout_of(p: &Project, t: usize) -> Vec<(u64, u64, u64)> {
        p.tracks[t].blocks.iter().map(|b| (b.offset, b.start, b.len)).collect()
    }

    #[test]
    fn copy_paste_duplicates() {
        let p = Project::from_source(ramp(48_000, 1, 1000));
        let clip = copy(&p, 0, 100..400);
        let e = insert(&p, 0, 1000, &clip, &TaskCtl::default()).unwrap();
        assert_eq!(e.project.len(), 1300);
        // Past the seam crossfade the pasted audio is the copied audio.
        let out = render(&e.project, 1000..1300);
        assert_eq!(out[0][150], p.tracks[0].blocks[0].source.data[0][250]);
    }

    fn gapped() -> Project {
        let s = ramp(48_000, 1, 10_000);
        let mut p = Project::from_source(s.clone());
        p.tracks[0].blocks = vec![
            Block { offset: 0, source: s.clone(), start: 0, len: 1000, fx: None, name: None },
            Block { offset: 2000, source: s.clone(), start: 5000, len: 1000, fx: None, name: None },
            Block { offset: 4000, source: s, start: 8000, len: 1000, fx: None, name: None },
        ];
        p
    }

    #[test]
    fn trim_edges_clamp_to_source_neighbours_and_min_length() {
        // Blocks: (0, src 0..1000), (2000, src 5000..6000), (4000, src 8000..9000); source is 10_000 long, 48 kHz (min 240).
        let p = gapped();
        let l = |e: Option<Edit>| layout(&e.map_or(p.clone(), |e| e.project));
        assert_eq!(l(trim_block(&p, 0, 1, true, 2300)), vec![(0, 0, 1000), (2300, 5300, 700), (4000, 8000, 1000)], "left trim moves offset and start");
        assert_eq!(l(trim_block(&p, 0, 1, true, 1500)), vec![(0, 0, 1000), (1500, 4500, 1500), (4000, 8000, 1000)], "extend back");
        assert_eq!(l(trim_block(&p, 0, 1, true, 500)), vec![(0, 0, 1000), (1000, 4000, 2000), (4000, 8000, 1000)], "stops at the neighbour");
        assert_eq!(l(trim_block(&p, 0, 1, true, 3000 - 10)), vec![(0, 0, 1000), (2760, 5760, 240), (4000, 8000, 1000)], "minimum length");
        assert_eq!(l(trim_block(&p, 0, 0, true, 0))[0], (0, 0, 1000), "no change at the start of the source");
        assert_eq!(l(trim_block(&p, 0, 1, false, 2500))[1], (2000, 5000, 500), "right trim");
        assert_eq!(l(trim_block(&p, 0, 1, false, 3500))[1], (2000, 5000, 1500), "extend forward");
        assert_eq!(l(trim_block(&p, 0, 1, false, 9000))[1], (2000, 5000, 2000), "stops at the next block");
        assert_eq!(l(trim_block(&p, 0, 2, false, 99_999))[2], (4000, 8000, 2000), "stops at the end of the source");
        assert_eq!(l(trim_block(&p, 0, 1, false, 0))[1], (2000, 5000, 240), "minimum length");
        // Far past the source's start the left edge stops there: block at 100 showing source 0..., can't extend back.
        let mut q = p.clone();
        q.tracks[0].blocks[1] = Block { offset: 2000, start: 300, ..q.tracks[0].blocks[1].clone() };
        assert_eq!(l(trim_block(&q, 0, 1, true, 1000))[1], (1700, 0, 1300), "stops at the start of the source");
        // One undo step.
        let mut ed = crate::core::editor::Editor::new(p.clone(), None);
        ed.apply(trim_block(&p, 0, 1, true, 2300).unwrap()).unwrap();
        assert!(trim_block(&p, 0, 0, true, 0).is_none());
        ed.undo().unwrap();
        assert_eq!(layout(ed.project()), layout(&p));
        assert!(!ed.can_undo());
    }

    #[test]
    fn ripple_delete_includes_gaps() {
        let e = delete(&gapped(), 0, 500..2500);
        assert_eq!(layout(&e.project), vec![(0, 0, 500), (500, 5500, 500), (2000, 8000, 1000)]);
        // Deleting only a gap closes it.
        let e = delete(&gapped(), 0, 1000..2000);
        assert_eq!(layout(&e.project), vec![(0, 0, 1000), (1000, 5000, 1000), (3000, 8000, 1000)]);
        // Past the end is clamped.
        assert_eq!(delete(&gapped(), 0, 4500..99_999).project.len(), 4500);
    }

    #[test]
    fn blocks_removed_on_three_tracks_move_nothing_and_a_picked_gap_closes_on_its_track() {
        let mut p = Project::from_source(ramp(48_000, 1, 10_000));
        p = split_at(&split_at(&p, &[0], 2000).unwrap().project, &[0], 5000).unwrap().project;
        for _ in 0..2 {
            p = duplicate_track(&p, 0).project;
        }
        let e = remove_spans(&p, &(0..3).map(|t| (t, 2000..5000)).collect::<Vec<_>>());
        for t in 0..3 {
            assert_eq!(layout_of(&e.project, t), [(0, 0, 2000), (5000, 5000, 5000)]);
        }
        assert!(e.changes.is_empty(), "no position moves");
        // The gap of track 1, with a block of track 2 in the same selection.
        let e = remove_spans(&e.project, &[(1, 2000..5000), (2, 0..2000)]);
        assert_eq!(layout_of(&e.project, 0), [(0, 0, 2000), (5000, 5000, 5000)]);
        assert_eq!(layout_of(&e.project, 1).iter().map(|b| b.2).sum::<u64>(), 7000);
        assert_eq!((e.project.tracks[1].len(), layout_of(&e.project, 2)), (7000, vec![(5000, 5000, 5000)]));
        // Trim keeps the middle where it is; a paste into the hole of a cut pushes nothing.
        assert_eq!(layout(&trim_spans(&p, &[(0, 2000..5000)]).project), [(2000, 2000, 3000)]);
        let holes = remove_spans(&p, &[(0, 2000..5000), (1, 2000..5000)]).project;
        let e = paste(&holes, 0, 2000, &copy_spans(&p, &[(0, 2000..5000), (1, 2000..5000)]), &TaskCtl::default()).unwrap();
        assert!((0..3).all(|t| e.project.tracks[t].len() == 10_000));
        assert_eq!((map_position(2000, &e.changes), map_position(6000, &e.changes)), (5000, 6000));
    }

    #[test]
    fn delete_many_is_one_edit() {
        let e = delete_many(&gapped(), 0, &[100..200, 1500..2100, 4900..9999]);
        assert_eq!(layout(&e.project), vec![(0, 0, 100), (100, 200, 800), (1400, 5100, 900), (3300, 8000, 900)]);
        assert_eq!(e.changes, vec![Change::Remove(4900..5000), Change::Remove(1500..2100), Change::Remove(100..200)]);
        assert_eq!(map_position(4000, &e.changes), 3300);
        assert_eq!(map_position(150, &e.changes), 100);
    }

    #[test]
    fn paste_past_a_track_end_lands_at_the_playhead() {
        let p = add_track(&Project::from_source(ramp(48_000, 1, 1000)), 1).project;
        let clip = copy(&p, 0, 0..300);
        let e = paste(&p, 1, 5000, &vec![(0, clip)], &TaskCtl::default()).unwrap();
        assert_eq!((e.project.tracks[1].blocks[0].offset, e.project.tracks[1].len()), (5000, 5300));
    }

    #[test]
    fn trim_keeps_selection() {
        let e = trim(&gapped(), 0, 500..2500);
        assert_eq!(layout(&e.project), vec![(0, 500, 500), (1500, 5000, 500)]);
        assert_eq!(e.project.len(), 2000);
    }

    #[test]
    fn better_source_raises_project_format() {
        let p = Project::from_source(ramp(22_050, 1, 22_050));
        let good = Clip::from_source(ramp(48_000, 2, 4800));
        let e = insert(&p, 0, 11_025, &good, &TaskCtl::default()).unwrap();
        assert_eq!((e.project.sample_rate, e.project.channels), (48_000, 2));
        assert_eq!(e.changes, vec![Change::Rate { from: 22_050, to: 48_000 }, step(24_000, 28_800)]);
        assert_eq!((e.project.len(), e.project.tracks[1].blocks[0].offset), (48_000, 24_000));
        for s in e.project.sources() {
            assert_eq!((s.rate, s.channels()), (48_000, 2));
        }
        // A worse source is converted up, the project keeps its format.
        let worse = Clip::from_source(ramp(8000, 1, 800));
        let e2 = insert(&e.project, 0, 0, &worse, &TaskCtl::default()).unwrap();
        assert_eq!((e2.project.sample_rate, e2.project.channels), (48_000, 2));
        assert_eq!(e2.changes, vec![step(0, 4800)]);
        // Inserting into an empty project adopts the source format.
        let e3 = insert(&Project::default(), 0, 0, &worse, &TaskCtl::default()).unwrap();
        assert_eq!((e3.project.sample_rate, e3.project.channels, e3.project.len()), (8000, 1, 800));
    }

    #[test]
    fn playhead_mapping() {
        let del = [Change::Remove(1000..2000)];
        assert_eq!(map_position(500, &del), 500);
        assert_eq!(map_position(1500, &del), 1000);
        assert_eq!(map_position(2500, &del), 1500);
        let ins = [Change::Insert { at: 1000, len: 300 }];
        assert_eq!(map_position(999, &ins), 999);
        assert_eq!(map_position(1000, &ins), 1300);
        let mv = [Change::Move { from: 2000..3000, to: 2500 }];
        assert_eq!(map_position(2100, &mv), 2600);
        assert_eq!(map_position(1900, &mv), 1900);
        assert_eq!(map_position(1000, &[Change::Rate { from: 24_000, to: 48_000 }]), 2000);
        // Undo maps back.
        let trim = trim(&gapped(), 0, 500..2500).changes;
        assert_eq!(map_position(map_position(2200, &trim), &invert(&trim)), 2200);
    }

    fn five() -> Project {
        let s = ramp(48_000, 1, 10_000);
        let mut p = Project::from_source(s.clone());
        p.tracks[0].blocks = (0..5).map(|i| Block { offset: i * 1000, source: s.clone(), start: i * 2000, len: 1000, fx: None, name: None }).collect();
        p
    }

    #[test]
    fn a_block_put_a_little_over_its_neighbour_stops_against_it() {
        let mut p = five();
        p.tracks[0].blocks.remove(3); // room at 3000..4000
        let to = |from: usize, to: u64| move_block_to(&p, 0, from, 0, to, false).map(|(e, l)| (layout(&e.project), l[0].1.clone(), e.project.tracks.len()));
        let moved = |at: u64| Some((vec![(0, 0, 1000), (1000, 2000, 1000), (at, 4000, 1000), (4000, 8000, 1000)], at..at + 1000, 1));
        assert_eq!(to(2, 2600), moved(2600));
        assert_eq!(to(2, 3400), moved(3000), "400 over the block at 4000: against its edge");
        assert_eq!(to(2, 1600), None, "400 over the one at 1000: against its edge is where it was");
        // More than half over it, a track of its own.
        assert_eq!(to(2, 3600).map(|x| (x.1, x.2)), Some((3600..4600, 2)));
        // A copy finds its own original in the way.
        let (e, l) = move_block_to(&p, 0, 2, 0, 2700, true).unwrap();
        assert_eq!((l[0].1.clone(), e.project.tracks[0].blocks.len(), e.project.tracks.len()), (3000..4000, 5, 1));
        // One undo step.
        let mut ed = crate::core::editor::Editor::new(p.clone(), None);
        let (e, _) = move_block_to(&p, 0, 2, 0, 2600, false).unwrap();
        assert_eq!(e.changes, vec![Change::Move { from: 2000..3000, to: 2600 }]);
        ed.apply(e).unwrap();
        ed.undo().unwrap().unwrap();
        assert_eq!(layout(ed.project()), layout(&p));
        assert!(move_block_to(&p, 0, 2, 0, 2000, false).is_none() && move_block_to(&p, 0, 9, 1, 0, false).is_none() && move_block_to(&p, 0, 1, 7, 0, false).is_none());
    }

    /// B1, B4, C2: whatever lands where there is no room goes on a new track at the same time; nothing there is cut or moved.
    #[test]
    fn what_lands_on_a_block_goes_on_a_new_track_and_nothing_else_changes() {
        let ctl = TaskCtl::default();
        let mut p = five();
        p.tracks[0].fx.set("eq", vec![9.0, -6.0, 0.0]);
        (p.tracks[0].name, p.tracks[0].volume_db) = ("Keys 3".into(), -6.0);
        let clip = copy(&p, 0, 0..1000);
        let voice = Source::new(48_000, vec![vec![0.1; 1000]], SourceInfo::default());
        let gone = |p: &Project, i: usize| { let mut p = p.clone(); p.tracks[0].blocks.remove(i); layout(&p) };
        let cases = [
            ("a paste", paste(&p, 0, 500, &vec![(0, clip.clone())], &ctl).unwrap(), 500, layout(&p)),
            ("a file", insert(&p, 0, 500, &clip, &ctl).unwrap(), 500, layout(&p)),
            ("a voice take", add_voice_take(&p, 0, 500, voice, "take 1", &ctl).unwrap(), 500, layout(&p)),
            ("Duplicate", move_blocks(&p, &[(0, 1)], 1000, true).unwrap().0, 2000, layout(&p)),
            ("a moved block", move_block_to(&p, 0, 0, 0, 3000, false).unwrap().0, 3000, gone(&p, 0)),
        ];
        for (what, e, at, left) in cases {
            let t = &e.project.tracks;
            assert_eq!((layout(&e.project), t.len()), (left, 2), "{what}: the others stay where they are");
            assert_eq!((t[1].blocks.len(), t[1].blocks[0].offset, t[1].blocks[0].len), (1, at, 1000), "{what}: at the same time");
            assert_eq!((t[1].name.as_str(), t[1].volume_db, &t[1].fx), ("Keys 1", -6.0, &t[0].fx), "{what}: with the track's settings");
            assert_eq!(map_position(4500, &e.changes), 4500, "{what}: no position moves");
        }
        // Two tracks at once: each gets its own right under it.
        let two = duplicate_track(&p, 0).project;
        let e = paste(&two, 0, 500, &vec![(0, clip.clone()), (1, clip.clone())], &ctl).unwrap();
        assert_eq!(e.project.tracks.iter().map(|t| t.blocks.len()).collect::<Vec<_>>(), [5, 1, 5, 1]);
        assert_eq!((map_position(500, &e.changes), map_position(501, &e.changes)), (1500, 501), "only the playhead steps");
        // In a gap it stays on the track, and what follows does not move.
        p.tracks[0].blocks.remove(2);
        for e in [insert(&p, 0, 2000, &clip, &ctl).unwrap(), move_blocks(&p, &[(0, 0)], 2000, true).unwrap().0] {
            assert_eq!((e.project.tracks.len(), e.project.tracks[0].blocks.iter().map(|b| b.offset).collect::<Vec<_>>()), (1, vec![0, 1000, 2000, 3000, 4000]));
        }
    }

    #[test]
    fn several_blocks_move_together_and_keep_their_cuts() {
        let p = five();
        let offsets = |p: &Project| p.tracks.iter().map(|t| t.blocks.iter().map(|b| b.offset).collect::<Vec<_>>()).collect::<Vec<_>>();
        let (e, l) = move_blocks(&p, &[(0, 1), (0, 4)], 6000, false).unwrap();
        assert_eq!((offsets(&e.project), l.iter().map(|x| x.1.clone()).collect::<Vec<_>>()), (vec![vec![0, 2000, 3000, 7000, 10_000]], vec![7000..8000, 10_000..11_000]));
        // One of them has no room: they stay together, on a new track.
        let (e, _) = move_blocks(&p, &[(0, 0), (0, 1)], 2000, false).unwrap();
        assert_eq!(offsets(&e.project), [vec![2000, 3000, 4000], vec![2000, 3000]]);
        // Down a track, each on the one under its own; back up it is the song as it was. Never off the tracks.
        let mut two = duplicate_track(&duplicate_track(&p, 0).project, 0).project;
        two.tracks[1].blocks.truncate(1);
        two.tracks[2].blocks.clear();
        let (e, l) = move_group(&two, &[(0, 1), (1, 0)], 1, 6000, false).unwrap();
        assert_eq!(offsets(&e.project), [vec![0, 2000, 3000, 4000], vec![7000], vec![6000]]);
        assert_eq!(l, [(two.tracks[1].id, 7000..8000), (two.tracks[2].id, 6000..7000)]);
        let (back, _) = move_group(&e.project, &[(1, 0), (2, 0)], -1, -6000, false).unwrap();
        assert_eq!(offsets(&back.project), offsets(&two));
        assert!(move_group(&two, &[(0, 1), (1, 0)], 2, 0, false).is_none() && move_group(&two, &[(0, 1), (1, 0)], -1, 0, false).is_none());
        // Never before 0.
        assert!(move_blocks(&p, &[(0, 0), (0, 1)], -5000, false).is_none());
        assert!(move_blocks(&p, &[(0, 1)], 0, false).is_none() && move_blocks(&p, &[], 10, false).is_none());
        // Two touching halves of one source stay two blocks (the cut is kept).
        let mut cut = p.clone();
        cut.tracks[0].blocks = vec![Block { offset: 0, start: 0, len: 500, ..p.tracks[0].blocks[0].clone() }, Block { offset: 500, start: 500, len: 500, ..p.tracks[0].blocks[0].clone() }];
        assert_eq!(move_blocks(&cut, &[(0, 0), (0, 1)], 300, false).unwrap().0.project.tracks[0].blocks.len(), 2);
        // Copies leave the originals.
        let (e, _) = move_blocks(&p, &[(0, 1), (0, 3)], 10_000, true).unwrap();
        assert_eq!((layout(&e.project)[..5].to_vec(), e.project.tracks[0].blocks.len()), (layout(&p), 7));
    }

    /// D3: an edit joins only its own seam: the cuts the user made elsewhere on the track stay.
    #[test]
    fn cuts_stay_when_something_else_is_edited() {
        let ctl = TaskCtl::default();
        let p = split_at(&split_at(&Project::from_source(ramp(48_000, 1, 9000)), &[0], 3000).unwrap().project, &[0], 6000).unwrap().project;
        let starts = |p: &Project| p.tracks[0].blocks.iter().map(|b| b.offset).collect::<Vec<_>>();
        assert_eq!(starts(&delete(&p, 0, 100..200).project), [0, 100, 2900, 5900]);
        assert_eq!(starts(&insert(&p, 0, 9000, &Clip::from_source(ramp(48_000, 1, 10)), &ctl).unwrap().project), [0, 3000, 6000, 9000]);
        assert_eq!(starts(&move_block_to(&p, 0, 2, 0, 8000, false).unwrap().0.project), [0, 3000, 8000]);
        // Pasting back what was cut gives one block again.
        let p = Project::from_source(ramp(48_000, 1, 9000));
        let (e, clip) = (remove_spans(&p, &[(0, 3000..6000)]), copy(&p, 0, 3000..6000));
        assert_eq!(layout(&insert(&e.project, 0, 3000, &clip, &ctl).unwrap().project), [(0, 0, 9000)]);
    }

    /// D4, D5: blocks from two tracks land in two new tracks that sound like the ones they left.
    #[test]
    fn a_group_from_two_tracks_makes_two_tracks_with_their_sound() {
        let mut p = duplicate_track(&Project::from_source(ramp(48_000, 1, 9000)), 0).project;
        (p.tracks[1].volume_db, p.tracks[1].pan) = (-6.0, 0.5);
        p.tracks[1].instrument.preset = "Organ".into();
        p.tracks[1].voice = Some(VoiceSet::natural());
        let p = split_at(&p, &[1], 4000).unwrap().project;
        let (e, _) = to_new_track(&p, &[(1, 1), (0, 0), (1, 0)], 500, false).unwrap();
        let t = &e.project.tracks;
        assert_eq!(t.iter().map(|t| t.blocks.iter().map(|b| b.len).sum::<u64>()).collect::<Vec<_>>(), [0, 0, 9000, 9000]);
        assert_eq!((t[3].volume_db, t[3].pan, t[3].instrument.preset.as_str(), t[3].voice), (-6.0, 0.5, "Organ", p.tracks[1].voice));
        assert_eq!((t[2].volume_db, t[3].blocks.len()), (0.0, 2));
        assert_ne!(t[2].name, t[3].name);
    }

    /// D14: a sound used on several tracks is converted once when the rate goes up.
    #[test]
    fn a_shared_sound_is_converted_once() {
        let p = duplicate_track(&duplicate_track(&Project::from_source(ramp(44_100, 1, 9000)), 0).project, 0).project;
        let up = insert_as_track(&p, 0, &Clip::from_source(ramp(48_000, 1, 10)), "b", &TaskCtl::default()).unwrap().project;
        assert_eq!(up.sources().len(), 2);
    }
}

//! Track headers, time ruler and one lane per track: drawing from the peak columns, selection,
//! playhead, block strips, and the mouse rules (click selects a block, a drag on a block moves it, a drag on an edge
//! trims it (a moved block sticks to the edges of its neighbours, Alt: free), a press on the playhead line or head drags the playhead, a drag in empty space draws a rectangle that selects the blocks it touches, a drag in the ruler sets
//! the loop zone, Alt+drag copies; wheel: time over the lanes, tracks over the headers, Ctrl+wheel: zoom).

use super::{
    bubble::{self, Bubble},
    find::EVERY_TRACK,
    theme::{self, *},
    tracks::{header, Headers, TrackEvent, HEADER_W},
};
use crate::core::{
    edit,
    effects::chain::Geo,
    model::{Block, Project, Track},
    peaks,
};
use eframe::egui::{self, pos2, vec2, Color32, CornerRadius, CursorIcon, FontId, Mesh, PointerButton, Rect, RichText, Sense, Stroke, Ui};
use std::{collections::HashMap, ops::Range};

/// Right inset of the time axis (mockup).
const INSET_R: f32 = 16.0;
/// Track height: default and drag limits; a stereo track (not a mono one in a stereo project) shows L and R lanes from `LR_H` on.
pub const TRACK_H: f32 = 104.0;
pub const MIN_TRACK_H: f32 = 48.0;
pub const MAX_TRACK_H: f32 = 300.0;
pub const LR_H: f32 = 140.0;
/// The grip at the bottom of a header that sets the height.
const GRIP_H: f32 = 8.0;
/// The "+ Track" row under the tracks (a block or file dropped there makes a new track).
pub const ADD_ROW: f32 = 46.0;
/// A block dragged to another track floats under the mouse at this height.
const FLOAT_H: f32 = 44.0;
/// Peak 1.0 reaches this share of the half height.
const AMP: f32 = 0.9;
/// A song longer than ZOOM_OUT_SECS zooms out to the whole song and this much more on the right (a block can be dragged past the end).
const END_MARGIN: f64 = 1.10;
/// The furthest zoom-out shows this many seconds across (one hour), whatever the song length.
const ZOOM_OUT_SECS: f64 = 3600.0;
/// Most zoomed in: 16 pixels per sample.
const MIN_FPP: f64 = 1.0 / 16.0;
/// Width of the dark seam drawn where one block ends exactly where the next starts.
const SEAM_W: f32 = 2.0;

/// A block's left or right edge grabs the mouse within this many pixels (below the top strip).
const EDGE_PX: f32 = 5.0;
/// The playhead grabs the mouse within this many pixels of its line in the lanes, and of its head in the ruler.
const HEAD_PX: f32 = 4.0;
const HEAD_RULER_PX: f32 = 5.0;
/// A dragged block sticks butted to a block edge (or the song start) within this many pixels, and lets go once the mouse is this far past it.
const SNAP_PX: f32 = 12.0;
const UNSNAP_PX: f32 = 20.0;
/// A drag scrolls the timeline while the pointer is inside the lanes within this many pixels of the left or right edge.
const AUTO_SCROLL_PX: f32 = 30.0;
/// The volume line of a block grabs the mouse within this many pixels.
const LINE_PX: f32 = 4.0;
const VOL_KEY: &str = "amplify";
/// 0 dB sits this far down the lane (not in the middle, where a block is usually grabbed): louder above it, quieter below.
const ZERO_AT: f32 = 0.35;

/// The block's Volume range in dB (the bubble's bar), and the line's height in a lane at `top` of height `h` (the waveform's box).
fn vol_range() -> (f32, f32) {
    let p = &crate::core::effects::find(VOL_KEY).expect("amplify exists").params()[0];
    (p.min, p.max)
}
fn vol_box(top: f32, h: f32) -> (f32, f32) {
    (top + 2.0 + BLOCK_STRIP_H, top + h - 3.0)
}
pub(in crate::gui) fn vol_y(top: f32, h: f32, db: f32) -> f32 {
    let (lo, hi) = vol_range();
    let (a, z) = vol_box(top, h);
    let t = if db >= 0.0 { ZERO_AT * (1.0 - db / hi) } else { ZERO_AT + (1.0 - ZERO_AT) * db / lo };
    a + t * (z - a)
}
fn vol_db(top: f32, h: f32, y: f32) -> f32 {
    let (lo, hi) = vol_range();
    let (a, z) = vol_box(top, h);
    let t = ((y - a) / (z - a)).clamp(0.0, 1.0);
    let db = if t <= ZERO_AT { hi * (1.0 - t / ZERO_AT) } else { lo * (t - ZERO_AT) / (1.0 - ZERO_AT) };
    (db * 10.0).round() / 10.0
}
fn block_db(b: &Block) -> f32 {
    b.fx.as_ref().and_then(|f| f.mix.volume_db).map_or(0.0, |v| v.value)
}

/// A fade handle grabs the mouse within this many pixels, in the block's top strip; at no fade it sits `FADE_INSET` inside the edge
/// (so it never covers the trim edge) and moves inward with the fade. Blocks narrower than `4 * FADE_INSET` have none.
const HANDLE_PX: f32 = 6.0;
pub(in crate::gui) const FADE_INSET: f32 = 8.0;
/// The block's (fade in, fade out) in frames as they play (a bypassed fade is 0; both together never pass the block).
fn block_fades(b: &Block) -> (u64, u64) {
    let Some(f) = b.fx.as_ref() else { return (0, 0) };
    let (before, after) = f.mix.within.unwrap_or_default();
    let fin = f.mix.fade_in.filter(|s| s.on).map_or(0, |s| s.value.saturating_sub(before)).min(b.len);
    (fin, f.mix.fade_out.filter(|s| s.on).map_or(0, |s| s.value.saturating_sub(after)).min(b.len - fin))
}

/// Visible part of the timeline: first frame at the left edge and frames per pixel.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct View {
    pub start: f64,
    /// 0 = not laid out yet: fit the whole project on the first frame.
    pub fpp: f64,
}

enum Drag {
    None,
    /// The playhead is held: it follows the mouse, playback restarts on release.
    Head,
    /// A drag in the ruler: the loop zone.
    /// `head`: where the playhead was at the press (a zone end snaps to it; the playhead itself follows the zone start).
    Zone { anchor: u64, head: u64 },
    /// A drag in empty space: the rectangle from this frame and lane-content height to the mouse selects the blocks it touches.
    /// `base`: what stays selected (Ctrl held at the press), the rectangle's blocks are added to it.
    Marquee { frame: u64, y: f32, base: Selection },
    /// `dest`: the lane under the mouse (the track count: under the last track, a new track; `None` outside the lanes: it snaps back). `group`: every selected block moves
    /// by the same time and the same number of tracks (`dest` is then no further than all of them can go, or the track count under the last track).
    /// `copy` (Alt at the press): the originals stay and copies land. `stuck`: the `to` it is snapped at; `skip`: the `to` it just got free from (not snapped to again).
    Block { track: usize, idx: usize, grab: u64, to: u64, dest: Option<usize>, group: bool, copy: bool, stuck: Option<u64>, skip: Option<u64> },
    /// Trimming one edge of a block: `to` is where the edge is now, `grab` how far the press was past it (signed frames).
    Edge { track: usize, idx: usize, left: bool, grab: i64, to: u64 },
    /// Dragging a block's volume line (the block's Volume setting).
    Volume { track: usize, idx: usize },
    /// Dragging a block's fade handle (`out`: the fade out), the block's Fade in / Fade out.
    Fade { track: usize, idx: usize, out: bool },
}

/// The selection: (track id, frames), one per block (or per gap, after a double-click), sorted along each track.
pub type Selection = Vec<(u64, Range<u64>)>;

/// (track index, block index) of the blocks the selection names.
pub fn selected_blocks(p: &Project, sel: &[(u64, Range<u64>)]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for (id, r) in sel {
        if let Some(t) = p.track_index(*id)
            && let Some(i) = p.tracks[t].blocks.iter().position(|b| b.offset == r.start && b.end() == r.end)
        {
            out.push((t, i));
        }
    }
    out
}

/// The track the block held on `track` goes to with the mouse on `lane`, all of `picks` moving as far as it and none leaving the `n` tracks.
fn group_dest(picks: &[(usize, usize)], track: usize, lane: usize, n: usize) -> usize {
    let on = || picks.iter().map(|x| x.0);
    let (first, last) = (on().min().unwrap_or(track), on().max().unwrap_or(track));
    lane.clamp(track - first.min(track), track + (n - 1).saturating_sub(last))
}

/// `sel` once an edge of block `idx` of track `track` moved (`old` to `new`): the block stays selected at its new size.
pub fn sel_after_trim(old: &Project, new: &Project, sel: &[(u64, Range<u64>)], track: usize, idx: usize) -> Selection {
    let span = |p: &Project| p.tracks.get(track).and_then(|t| t.blocks.get(idx).map(|b| (t.id, b.offset..b.end())));
    let (was, now) = (span(old), span(new));
    sel.iter().map(|s| now.as_ref().filter(|_| was.as_ref() == Some(s)).unwrap_or(s).clone()).collect()
}

/// What everything that is dragged sticks to: the song start, both edges of every block of any track (but those of `but`), the playhead at `head`.
fn magnets(p: &Project, head: Option<u64>, but: &[(usize, usize)]) -> Vec<u64> {
    let blocks = p.tracks.iter().enumerate().flat_map(|(t, tr)| tr.blocks.iter().enumerate().map(move |(i, b)| (t, i, b)));
    let edges = blocks.filter(|(t, i, _)| !but.contains(&(*t, *i))).flat_map(|(.., b)| [b.offset, b.end()]);
    std::iter::once(0).chain(edges).chain(head).collect()
}

/// Where the dragged span (from `lo` to `hi` frames past its anchor) should have its anchor so that one of its ends is on one of `to`.
/// `None` when none is within `thr` frames of `raw` or the one at `skip`.
fn snap_to(raw: u64, (lo, hi): (i64, i64), to: &[u64], thr: i64, skip: Option<u64>) -> Option<u64> {
    let cands = to.iter().flat_map(|&e| [e as i64 - lo, e as i64 - hi]);
    let best = cands.filter(|&c| c >= 0 && Some(c as u64) != skip && (c - raw as i64).abs() <= thr).min_by_key(|&c| (c - raw as i64).abs())?;
    Some(best as u64)
}

/// `raw`, or the nearest of `to` within `thr` frames.
fn snap(raw: u64, to: &[u64], thr: i64) -> u64 {
    snap_to(raw, (0, 0), to, thr, None).unwrap_or(raw)
}

/// The blocks that the rectangle `frames` x `ys` (content heights, 0 = top of the first lane) touches.
fn blocks_in(p: &Project, tops: &[f32], frames: Range<u64>, ys: Range<f32>) -> Selection {
    let mut out = Vec::new();
    for (i, t) in p.tracks.iter().enumerate() {
        if tops[i + 1] < ys.start || tops[i] > ys.end {
            continue;
        }
        out.extend(t.blocks.iter().filter(|b| b.offset <= frames.end && b.end() > frames.start).map(|b| (t.id, b.offset..b.end())));
    }
    out
}

/// Per-document canvas state.
pub struct Wave {
    pub view: View,
    /// The user scrolled, panned or zoomed during playback: stop following until a seek, a play or the playhead is back in view.
    pub free: bool,
    /// The view before a double-click on the ruler showed the whole song.
    before_whole: Option<View>,
    away: bool,
    /// The selected blocks.
    pub sel: Selection,
    /// The loop zone set by a drag in the ruler: where playback runs (and loops) instead of the whole song.
    pub zone: Option<Range<u64>>,
    pub playhead: u64,
    /// Id of the selected track (the first one when it is gone).
    pub track: u64,
    pub heads: Headers,
    /// Track id -> height, for tracks not at `TRACK_H` (kept in the session).
    pub heights: HashMap<u64, f32>,
    /// While a file is dragged over: the track it would go into (`None`: a new track).
    pub drop_into: Option<u64>,
    scroll_y: f32,
    /// The selected track the lanes were last scrolled for: another one is brought on screen once.
    seen: u64,
    /// The zoom under way: where the mouse is, the frame it holds, and the view it left. Notches from the same place turn
    /// around the same frame, so zooming out then in comes back.
    zoom_at: Option<(f32, f64, View)>,
    /// Where the canvas was drawn last frame (the dev drive clicks from it).
    pub area: Rect,
    drag: Drag,
    /// The block edge (track, block, left?) under the mouse or being dragged, as last drawn (the dev drive reads it).
    pub edge: Option<(usize, usize, bool)>,
    /// Width of the time axis in points, from the last frame.
    pub(crate) width: f32,
    /// What the right-click menu is open for.
    pub menu: Option<Target>,
    /// The canvas's response of this frame, for its right-click menu.
    pub resp: Option<egui::Response>,
    /// The shortcuts the bubble shows.
    pub shortcuts: std::collections::BTreeMap<String, Vec<String>>,
    /// The right-click bubble of a block.
    pub bubble: Option<Bubble>,
    /// A take is starting (project rate, frame): the view opens to 30 s on the next layout if it shows less than 10 s.
    take_open: Option<(u32, u64)>,
    /// Set by the window each frame.
    pub ghost: Option<Ghost>,
    /// Where the sound panel is (set by the window each frame): a block let go there is not moved but becomes the sound.
    pub sound_rect: Rect,
    /// A block is being dragged over the sound panel.
    pub over_sound: bool,
}

/// A phrase played without recording, waiting to be kept: (start, length, key) of its notes from `at`.
pub struct Ghost {
    pub track: usize,
    pub at: u64,
    pub len: u64,
    pub notes: Vec<(u64, u64, u8)>,
}

/// A take being recorded, drawn from its live bins over the block that stands in for it.
pub struct LiveTake<'a> {
    /// The track it goes in, where it starts and how long it is so far (project frames).
    pub track: usize,
    pub at: u64,
    pub len: u64,
    /// (min, max) per `peaks::BIN` frames of the take.
    pub bins: &'a [(f32, f32)],
    /// Project frames per take frame (rates differ when the project is not at the recording rate).
    pub ratio: f64,
}

/// While recording: at least this many seconds on screen, and half of it past the head.
const LIVE_VIEW: u64 = 60;

/// Find silences / clicks: detected regions (track index, range), each selected or not. Clicks toggle them.
pub struct Regions<'a> {
    pub ranges: &'a [(usize, Range<u64>)],
    pub on: &'a [bool],
}

/// Regions narrower than this still show and take clicks at this width.
const MIN_REGION_PX: f32 = 12.0;

/// What a right click was on, when it is not a block's bubble.
#[derive(Clone, Copy)]
pub enum Target {
    Ruler,
    Timeline,
    /// A block whose file is missing: (track, block).
    Missing(usize, usize),
}

pub enum Event {
    /// The ghost block's button.
    Keep,
    /// The playhead was moved by a click (playback seeks there).
    Seek(u64),
    /// A detected region was clicked.
    Toggle(usize),
    /// A block strip drag ended over track `dest`: one undo step.
    MoveBlock { track: usize, idx: usize, dest: usize, to: u64, copy: bool },
    /// Blocks `picks` (track, block) were let go under the last track: they go, moved by `delta` frames, into one new track (one undo step).
    ToNewTrack { picks: Vec<(usize, usize)>, delta: i64, copy: bool },
    /// A drag of one of several selected blocks ended: they all move by `lanes` tracks and `delta` frames (one undo step).
    MoveGroup { lanes: i64, delta: i64, copy: bool },
    /// A block edge drag ended: the edge goes to `to` (one undo step).
    TrimBlock { track: usize, idx: usize, left: bool, to: u64 },
    /// A block was let go over the sound panel: that sound plays it. The block stays where it was.
    BlockToSound { track: usize, idx: usize },
    /// A header control (selection is handled here).
    Track(TrackEvent),
    /// The bubble of several blocks, `picks` (track, index), asks for `act` on all of them.
    Bubble { picks: Vec<(usize, usize)>, act: bubble::Act },
    /// The bubble of block `idx` of track `track` asks for `act`.
    Block { track: usize, idx: usize, act: bubble::Act },
}

impl Wave {
    pub fn new(view: View) -> Self {
        Wave { view, free: false, before_whole: None, away: false, sel: Vec::new(), zone: None, playhead: 0, track: 0, heads: Headers::default(), heights: HashMap::new(), drop_into: None, scroll_y: 0.0, seen: 0, zoom_at: None, area: Rect::NOTHING, drag: Drag::None, edge: None, width: 0.0, menu: None, resp: None, shortcuts: Default::default(), bubble: None, take_open: None, sound_rect: Rect::NOTHING, over_sound: false, ghost: None }
    }

    /// Index of the selected track in `p`.
    pub fn track_index(&self, p: &Project) -> usize {
        p.track_index(self.track).unwrap_or(0)
    }

    /// Selects track `i`; the selection goes when it moves to another track.
    pub fn pick(&mut self, p: &Project, i: usize) {
        if let Some(t) = p.tracks.get(i)
            && t.id != self.track
        {
            self.track = t.id;
            self.sel.clear();
        }
    }

    /// Selects one span in the selected track (what a click on a block does).
    pub fn select(&mut self, r: Range<u64>) {
        self.sel = vec![(self.track, r)];
    }

    /// From the first selected frame to the last, over every track (what export and playback take).
    pub fn range(&self) -> Option<Range<u64>> {
        Some(self.sel.iter().map(|s| s.1.start).min()?..self.sel.iter().map(|s| s.1.end).max()?)
    }

    /// The same, in the selected track only.
    pub fn track_range(&self) -> Option<Range<u64>> {
        let mine = || self.sel.iter().filter(|s| s.0 == self.track);
        Some(mine().map(|s| s.1.start).min()?..mine().map(|s| s.1.end).max()?)
    }

    /// Where playback runs: the loop zone, else the selected blocks' span.
    pub fn play_range(&self) -> Option<Range<u64>> {
        self.zone.clone().or_else(|| self.range())
    }

    /// The selected track is one that holds part of the selection (the first when it holds none).
    pub fn follow_sel(&mut self) {
        if !self.sel.is_empty() && !self.sel.iter().any(|s| s.0 == self.track) {
            self.track = self.sel[0].0;
        }
    }

    pub fn height(&self, id: u64) -> f32 {
        self.heights.get(&id).copied().unwrap_or(TRACK_H)
    }

    /// Top of each lane from the top of the first, plus the end of the last (n + 1 values).
    fn tops(&self, p: &Project) -> Vec<f32> {
        let mut v = vec![0.0];
        for t in &p.tracks {
            v.push(v[v.len() - 1] + self.height(t.id));
        }
        v
    }

    /// Screen top of lane `i` (`i` = track count: the row under the tracks), as last drawn.
    #[cfg(test)]
    pub fn lane_top(&self, p: &Project, i: usize) -> f32 {
        self.area.top() + RULER_H + self.tops(p)[i] - self.scroll_y
    }

    pub fn visible_frames(&self) -> f64 {
        self.width as f64 * self.view.fpp
    }

    pub fn dragging(&self) -> bool {
        !matches!(self.drag, Drag::None) || self.heads.grab.is_some()
    }

    /// While playing: pages forward when the playhead leaves the view (or jumps back on a loop).
    pub fn follow(&mut self, pos: u64) {
        let vis = self.visible_frames();
        let p = pos as f64;
        let inside = p >= self.view.start && p < self.view.start + vis;
        if self.free {
            // Only a playhead that left the view and came back resumes it.
            if !inside {
                self.away = true;
            } else if self.away {
                self.free = false;
            }
            return;
        }
        if vis > 0.0 && !self.dragging() && (p >= self.view.start + vis || p < self.view.start) {
            self.view.start = (p - vis * 0.05).max(0.0);
        }
    }

    /// Stopped: brings the playhead back on screen, in the middle.
    pub fn reveal(&mut self) {
        let (vis, p) = (self.visible_frames(), self.playhead as f64);
        if vis > 0.0 && !(self.view.start..self.view.start + vis).contains(&p) {
            self.view.start = (p - vis * 0.5).max(0.0);
        }
    }

    /// The whole song on screen; when it already is, the view before that.
    fn toggle_whole(&mut self, len: u64) {
        let whole = View { start: 0.0, fpp: (len as f64 / self.width as f64).max(1.0) };
        self.view = match self.before_whole.take() {
            Some(before) if self.view == whole => before,
            _ => {
                self.before_whole = Some(self.view);
                whole
            }
        };
        self.stop_following();
    }

    /// A take starts at frame `at`: if less than 10 s fit in the view, it opens to 30 s with the take's start near the
    /// left edge (a blank song's view is a few milliseconds wide). A wider view is left as the user has it.
    pub fn open_for_take(&mut self, rate: u32, at: u64) {
        self.take_open = Some((rate, at));
    }

    /// `open_for_take`, once the width of the lanes is known.
    fn apply_take_open(&mut self) {
        let Some((rate, at)) = self.take_open.take() else { return };
        let rate = rate.max(1) as f64;
        if self.view.fpp > 0.0 && self.visible_frames() >= 10.0 * rate {
            return;
        }
        self.view.fpp = 30.0 * rate / self.width as f64;
        self.view.start = (at as f64 - 30.0 * rate * 0.05).max(0.0);
    }

    fn stop_following(&mut self) {
        self.free = true;
        self.away = false;
    }

    fn clamp(&mut self, len: u64, rate: u32) {
        let w = self.width.max(1.0) as f64;
        // The furthest zoom-out: the whole song plus a margin, never less than ZOOM_OUT_SECS across (a view wider than the song keeps it at the left).
        let max_fpp = (len as f64 * END_MARGIN).max(ZOOM_OUT_SECS * rate as f64) / w;
        if self.view.fpp <= 0.0 {
            self.view = View { start: 0.0, fpp: (len as f64 / w).max(1.0) };
        }
        self.view.fpp = self.view.fpp.clamp(MIN_FPP, max_fpp);
        // Room after the end: the view stays where it is when the song gets shorter, and goes on until the end is at its left.
        let max_start = (len as f64 - 0.05 * w * self.view.fpp).max(0.0);
        self.view.start = self.view.start.clamp(0.0, max_start);
    }

    /// Draws headers, ruler and track lanes in `rect` and handles the mouse. `playing` is the live
    /// playback position. `drop_at`: where a file being dragged over the window is (the playhead
    /// follows it: the insert point). `live`: recording: only the wheel works, and the take is drawn
    /// with a red recording head. `regions`: a detection mode: clicks toggle regions or move the
    /// playhead, no rectangle.
    #[allow(clippy::too_many_arguments)]
    pub fn show(&mut self, ui: &mut Ui, rect: Rect, project: &Project, playing: Option<u64>, can_edit: bool, drop_at: Option<egui::Pos2>, live: Option<LiveTake>, regions: Option<Regions>) -> Vec<Event> {
        let mut events = Vec::new();
        self.area = rect;
        let len = project.len();
        let n = project.tracks.len();
        if let Some(t) = project.tracks.get(self.track_index(project)) {
            self.track = t.id;
        }
        let view_len = live.as_ref().map_or(len, |l| len.max(l.at + l.len + LIVE_VIEW / 2 * project.sample_rate as u64).max(LIVE_VIEW * project.sample_rate as u64));
        // A song with nothing in it shows 30 s, not a few milliseconds.
        let view_len = if view_len == 0 { 30 * project.sample_rate.max(1) as u64 } else { view_len };
        // A block dragged past the end of the song makes the view (and the song) longer while it is held.
        let view_len = match self.drag {
            Drag::Block { track, idx, to, .. } => project.tracks.get(track).and_then(|t| t.blocks.get(idx)).map_or(view_len, |b| view_len.max(to + b.len)),
            // A right edge pulled out: no further than its sound goes.
            Drag::Edge { track, idx, left: false, to, .. } => project.tracks.get(track).and_then(|t| t.blocks.get(idx)).map_or(view_len, |b| view_len.max(to.min(b.offset + b.window().1.saturating_sub(b.start)))),
            Drag::Zone { .. } => view_len.max(self.zone.as_ref().map_or(0, |z| z.end)),
            _ => view_len,
        };
        let x0 = rect.left() + HEADER_W;
        let ruler = Rect::from_min_max(pos2(x0, rect.top()), pos2(rect.right(), rect.top() + RULER_H));
        let lanes = Rect::from_min_max(pos2(x0, ruler.bottom()), rect.max);
        let heads_area = Rect::from_min_max(pos2(rect.left(), ruler.bottom()), pos2(x0, rect.bottom()));
        self.width = (rect.right() - INSET_R - x0).max(1.0);
        self.apply_take_open();
        self.clamp(view_len, project.sample_rate);
        let tops = self.tops(project);
        let content_h = tops[n] + ADD_ROW;
        let max_scroll = (content_h - lanes.height()).max(0.0);
        self.scroll_y = self.scroll_y.clamp(0.0, max_scroll);
        if n > 0 && self.track != self.seen && !self.dragging() {
            self.seen = self.track;
            let i = self.track_index(project);
            let on_screen = (tops[i + 1] - self.scroll_y).min(lanes.height()) - (tops[i] - self.scroll_y).max(0.0);
            if on_screen < MIN_TRACK_H {
                let to = if tops[i] < self.scroll_y { tops[i] } else { (tops[i + 1] - lanes.height()).min(tops[i]) };
                self.scroll_y = to.clamp(0.0, max_scroll);
            }
        }
        // What a drag held near an edge of the lanes scrolls: how far it is past `lo` or `hi`, for one 60th of a second.
        let frames = ui.input(|i| i.stable_dt).min(0.05) * 60.0;
        let past = |v: f32, lo: f32, hi: f32| (v - v.clamp(lo, hi.max(lo))).clamp(-AUTO_SCROLL_PX, AUTO_SCROLL_PX) * 0.5 * frames;
        let past_y = |y: f32| past(y, lanes.top() + AUTO_SCROLL_PX, lanes.bottom() - AUTO_SCROLL_PX);
        let View { start, fpp } = self.view;
        let x_of = |f: f64| x0 + ((f - start) / fpp) as f32;
        let raw_frame_at = |x: f32| (start + (x - x0) as f64 * fpp).max(0.0) as u64;
        let frame_at = |x: f32| raw_frame_at(x).min(len);
        let sy = self.scroll_y;
        let lane_y = |i: usize| lanes.top() + tops[i] - sy;
        let lane_h = |i: usize| tops[i + 1] - tops[i];
        let lane_at = |y: f32| if y >= lanes.top() { lane_index(&tops, y - lanes.top() + sy) } else { None };
        // Where a dragged block would land: its lane, or `n` (a new track) under the last one.
        let dest_at = |y: f32| lane_at(y).or((y >= lanes.top() && y - lanes.top() + sy >= tops[n]).then_some(n));
        let in_ruler = |p: egui::Pos2| p.y < ruler.bottom();
        // A file held over the window: the playhead shows the insert point, the lane (or the row
        // under the tracks) shows where it goes.
        let file_over = drop_at.filter(|p| rect.contains(*p));
        self.drop_into = file_over.and_then(|p| lane_at(p.y)).map(|i| project.tracks[i].id);
        if let Some(p) = file_over {
            self.sel.clear();
            self.playhead = raw_frame_at(p.x);
        }

        // Headers, clipped under the ruler, over the column's background.
        let p = ui.painter_at(rect);
        p.rect_filled(Rect::from_min_max(rect.min, pos2(x0, rect.bottom())), 0, HEADER_BG);
        p.rect_filled(Rect::from_min_max(rect.min, pos2(x0, ruler.bottom())), 0, PAGE);
        let mut heads_ui = ui.new_child(egui::UiBuilder::new().max_rect(heads_area));
        heads_ui.set_clip_rect(heads_area);
        self.heads.on_rail = false;
        let mut track_events = Vec::new();
        for (i, t) in project.tracks.iter().enumerate() {
            let r = Rect::from_min_size(pos2(rect.left(), lane_y(i)), vec2(HEADER_W, lane_h(i)));
            if r.bottom() >= heads_area.top() && r.top() <= heads_area.bottom() {
                header(&mut heads_ui, r, i, t, project.audible(i), t.id == self.track, can_edit, &mut self.heads, &mut track_events);
                // The grip at the bottom of the header sets the track height (on top of the header's reorder drag).
                let grip = heads_ui.interact(Rect::from_x_y_ranges(r.x_range(), r.bottom() - GRIP_H..=r.bottom() + 1.0), heads_ui.make_persistent_id(("grip", t.id)), Sense::drag());
                if grip.hovered() || grip.dragged() {
                    ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
                }
                if let Some(y) = grip.interact_pointer_pos().filter(|_| grip.dragged()).map(|p| p.y) {
                    // The track's bottom follows the mouse (the grip's middle stays under it).
                    self.heights.insert(t.id, (y - r.top() + GRIP_H / 2.0).clamp(MIN_TRACK_H, MAX_TRACK_H));
                }
            }
        }
        let add_y = lane_y(n) + (ADD_ROW - QUIET_BUTTON_H) / 2.0;
        let add = Rect::from_center_size(pos2(rect.left() + HEADER_W / 2.0, add_y + QUIET_BUTTON_H / 2.0), vec2(70.0, QUIET_BUTTON_H));
        let add_btn = egui::Button::new(RichText::new("+ Track").color(MUTED)).wrap_mode(egui::TextWrapMode::Extend).frame_when_inactive(false);
        if heads_ui.put(add, add_btn).clicked() {
            track_events.push(TrackEvent::Add(n));
        }
        for e in track_events {
            match e {
                TrackEvent::Select(i) => self.pick(project, i),
                e if can_edit => events.push(Event::Track(e)),
                _ => {}
            }
        }
        // Reordering: the drop slot (the nearest track boundary) follows the pointer; release moves the track.
        let mut slot = None;
        if let Some(from) = self.heads.grab {
            let (down, py) = ui.input(|i| (i.pointer.primary_down(), i.pointer.latest_pos().map(|p| p.y)));
            let s = py.map_or(from, |y| {
                let cy = y - lanes.top() + sy;
                (0..=n).min_by(|a, b| (tops[*a] - cy).abs().total_cmp(&(tops[*b] - cy).abs())).unwrap_or(from)
            });
            if down {
                let by = py.map_or(0.0, past_y);
                if by != 0.0 {
                    self.scroll_y = (self.scroll_y + by).clamp(0.0, max_scroll);
                    ui.ctx().request_repaint();
                }
                slot = Some(s);
                ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            } else {
                self.heads.grab = None;
                let to = if s > from { s - 1 } else { s };
                if from < n && to != from {
                    events.push(Event::Track(TrackEvent::Move { from, to }));
                }
            }
        }

        let resp = ui.interact(Rect::from_min_max(pos2(x0, rect.top()), rect.max), ui.make_persistent_id("wave"), if live.is_some() { Sense::hover() } else { Sense::click_and_drag() });
        let pointer = resp.interact_pointer_pos().or(resp.hover_pos());
        // The block under the mouse (anywhere in its lane): a plain press on it moves it.
        let block_at = |p: egui::Pos2| -> Option<(usize, usize)> {
            let t = lane_at(p.y)?;
            project.tracks[t].blocks.iter().position(|b| x_of(b.offset as f64) <= p.x && p.x < x_of(b.end() as f64)).map(|b| (t, b))
        };

        // The nearest block edge within `EDGE_PX`, below the top strip (a press this close to an edge trims, anywhere else on a block moves it).
        // Over a block only its own edges count, for a quarter of its width at most: the middle of a short one moves it.
        let edge_hit = |p: egui::Pos2| -> Option<(usize, usize, bool)> {
            let t = lane_at(p.y)?;
            if p.y < lane_y(t) + 2.0 + BLOCK_STRIP_H || p.y > lane_y(t) + lane_h(t) - 3.0 {
                return None;
            }
            let edges = project.tracks[t].blocks.iter().enumerate().flat_map(|(i, b)| [(i, true, b.offset), (i, false, b.end())]);
            let over = block_at(p).map(|(_, i)| i);
            let reach = over.map_or(EDGE_PX, |i| EDGE_PX.min((project.tracks[t].blocks[i].len as f64 / fpp) as f32 / 4.0));
            edges.filter(|e| over.is_none_or(|i| e.0 == i)).map(|(i, left, f)| (i, left, (x_of(f as f64) - p.x).abs())).filter(|e| e.2 <= reach).min_by(|a, b| a.2.total_cmp(&b.2)).map(|(i, left, _)| (t, i, left))
        };

        // Blocks whose volume line and fade handles can be used (not notes, not a missing file).
        let lineable = |b: &Block| can_edit && regions.is_none() && live.is_none() && b.notes().is_none() && !b.source.is_missing();
        // A block's volume line within `LINE_PX` (an edge, tested first, wins): a press on it sets the block's Volume.
        let line_hit = |p: egui::Pos2| -> Option<(usize, usize)> {
            let (t, i) = block_at(p)?;
            let b = &project.tracks[t].blocks[i];
            (lineable(b) && (p.y - vol_y(lane_y(t), lane_h(t), block_db(b))).abs() <= LINE_PX).then_some((t, i))
        };
        // Where a block's fade handle is drawn (`out`: the fade out's, on the right); `None` for a block too narrow to have them.
        let handle_x = |b: &Block, out: bool| -> Option<f32> {
            let (l, r) = (x_of(b.offset as f64), x_of(b.end() as f64));
            let (fin, fout) = block_fades(b);
            (r - l >= 4.0 * FADE_INSET).then(|| if out { r - FADE_INSET - (fout as f64 / fpp) as f32 } else { l + FADE_INSET + (fin as f64 / fpp) as f32 })
        };
        // A fade handle under the pointer (in the block's top strip): (track, block, out).
        let fade_hit = |p: egui::Pos2| -> Option<(usize, usize, bool)> {
            let (t, i) = block_at(p)?;
            let b = &project.tracks[t].blocks[i];
            let top = lane_y(t) + 2.0;
            if !lineable(b) || p.y < top || p.y > top + BLOCK_STRIP_H {
                return None;
            }
            [false, true].into_iter().find(|&out| handle_x(b, out).is_some_and(|x| (x - p.x).abs() <= HANDLE_PX)).map(|out| (t, i, out))
        };

        // The playhead as drawn: its line in the lanes, its head in the ruler. It wins over every other press there, but one on a selected block.
        let held = selected_blocks(project, &self.sel);
        let head_x = x_of(if matches!(self.drag, Drag::Head) { self.playhead } else { playing.unwrap_or(self.playhead) } as f64);
        let head_hit = |p: egui::Pos2| {
            let reach = if in_ruler(p) { HEAD_RULER_PX } else { HEAD_PX };
            p.x >= x0 && (p.x - head_x).abs() <= reach && block_at(p).is_none_or(|b| !held.contains(&b))
        };
        // Screen span of each region, widened when too narrow to see or hit.
        let region_x = |r: &Range<u64>| {
            let (a, b) = (x_of(r.start as f64), x_of(r.end as f64));
            let grow = ((MIN_REGION_PX - (b - a)) / 2.0).max(0.0);
            a - grow..b + grow
        };

        // Mouse.
        if let Some(rg) = &regions {
            if resp.clicked()
                && let Some(p) = pointer
            {
                let lane = lane_at(p.y);
                match rg.ranges.iter().position(|(t, r)| (*t == EVERY_TRACK || Some(*t) == lane) && region_x(r).contains(&p.x)) {
                    Some(i) => events.push(Event::Toggle(i)),
                    None => {
                        self.playhead = frame_at(p.x);
                        events.push(Event::Seek(self.playhead));
                    }
                }
            }
        } else if resp.double_clicked() && pointer.is_some_and(in_ruler) {
            self.toggle_whole(view_len);
            ui.ctx().request_repaint();
        } else if let Some(p) = pointer.filter(|p| in_ruler(*p) && resp.clicked() && !resp.triple_clicked()) {
            // A click in the ruler moves the playhead and clears the loop zone.
            self.zone = None;
            self.playhead = raw_frame_at(p.x);
            events.push(Event::Seek(self.playhead));
        } else if let Some((track, idx, out)) = pointer.filter(|_| resp.double_clicked() || resp.middle_clicked()).and_then(fade_hit) {
            // Double-click or middle click on a fade handle: the fade is gone.
            events.push(Event::Block { track, idx, act: bubble::Act::Remove(if out { "fade-out" } else { "fade-in" }) });
        } else if let Some((track, idx)) = pointer.filter(|_| resp.double_clicked() || resp.middle_clicked()).and_then(line_hit) {
            // Double-click or middle click on the volume line: back to 0 dB.
            events.push(Event::Block { track, idx, act: bubble::Act::Set { key: VOL_KEY, param: 0, value: 0.0 } });
            events.push(Event::Block { track, idx, act: bubble::Act::End });
        } else if resp.double_clicked() || resp.triple_clicked() {
            // A block, or the gap before the next one; nothing past the last block. A third quick click keeps it: Delete with no selection removes the track.
            self.sel.clear();
            if let Some(p) = pointer
                && let Some(t) = lane_at(p.y)
            {
                self.pick(project, t);
                if let Some(r) = span_at(&project.tracks[t], frame_at(p.x)) {
                    self.playhead = r.start;
                    self.select(r);
                }
            }
        } else if resp.clicked()
            && let Some(p) = pointer
        {
            let ctrl_block = block_at(p).filter(|_| can_edit && ui.input(|i| i.modifiers.ctrl || i.modifiers.shift));
            if let Some((t, i)) = ctrl_block {
                // Ctrl (or Shift) + click on a block adds it to the selection, or takes it out; the playhead stays.
                let span = (project.tracks[t].id, project.tracks[t].blocks[i].offset..project.tracks[t].blocks[i].end());
                match self.sel.iter().position(|s| *s == span) {
                    Some(k) => drop(self.sel.remove(k)),
                    None => self.sel.push(span),
                }
                self.follow_sel();
            } else {
                if let Some(t) = lane_at(p.y) {
                    self.pick(project, t);
                }
                // A click on a block selects it; elsewhere it clears the selection. Either way it moves the playhead, past the end of the song too.
                let at = raw_frame_at(p.x);
                self.sel = block_at(p).map(|(t, i)| (project.tracks[t].id, project.tracks[t].blocks[i].offset..project.tracks[t].blocks[i].end())).into_iter().collect();
                self.playhead = at;
                events.push(Event::Seek(at));
            }
        }
        // A right-click: a block opens its bubble (and is selected, like after a click), a missing one has its own menu,
        // and so have the ruler and the empty timeline (`App::canvas_menus` draws them).
        if resp.secondary_clicked() {
            let hit = pointer.filter(|p| !in_ruler(*p)).and_then(block_at);
            let missing = hit.filter(|&(t, b)| project.tracks[t].blocks[b].source.is_missing());
            self.menu = match (pointer, missing, hit) {
                (Some(p), _, _) if in_ruler(p) => Some(Target::Ruler),
                (_, Some((t, b)), _) => Some(Target::Missing(t, b)),
                (Some(p), None, None) => {
                    if let Some(t) = lane_at(p.y) {
                        self.pick(project, t);
                    }
                    Some(Target::Timeline)
                }
                _ => None,
            };
            self.bubble = None;
            if missing.is_none()
                && can_edit
                && regions.is_none()
                && let Some((t, b)) = hit
                && let Some(p) = pointer
            {
                let blk = &project.tracks[t].blocks[b];
                let picked = selected_blocks(project, &self.sel);
                if picked.len() > 1 && picked.contains(&(t, b)) {
                    // On one of several selected blocks: the bubble is for all of them (this one first).
                    let first = (project.tracks[t].id, blk.offset);
                    let rest = picked.iter().filter(|&&x| x != (t, b)).map(|&(t, i)| (project.tracks[t].id, project.tracks[t].blocks[i].offset));
                    self.bubble = Some(Bubble::many(project, std::iter::once(first).chain(rest).collect()));
                } else {
                    // Inside the selection it stays: Cut, Trim and the clean-ups are for that part, not the whole block.
                    let (id, at) = (project.tracks[t].id, frame_at(p.x));
                    let held = self.sel.iter().any(|s| s.0 == id && s.1.contains(&at));
                    if held {
                        self.track = id;
                    } else {
                        self.pick(project, t);
                        self.sel = vec![(id, blk.offset..blk.end())];
                    }
                    let mut bubble = Bubble::new(project, id, blk.offset);
                    bubble.part = held && self.sel != [(id, blk.offset..blk.end())];
                    self.bubble = Some(bubble);
                }
                if let Some(bub) = &mut self.bubble {
                    bub.clicked_at = frame_at(p.x);
                }
            }
        }
        self.resp = Some(resp.clone());
        // Middle-button drag pans the view, like a hand.
        let panning = resp.dragged_by(PointerButton::Middle);
        if panning {
            self.stop_following();
            self.view.start -= resp.drag_delta().x as f64 * fpp;
        }
        if resp.drag_started_by(PointerButton::Primary)
            && let Some(origin) = ui.input(|i| i.pointer.press_origin())
        {
            let at = frame_at(origin.x);
            if live.is_none() && head_hit(origin) {
                self.drag = Drag::Head;
            } else if in_ruler(origin) {
                let thr = if ui.input(|i| i.modifiers.alt) { -1 } else { (SNAP_PX as f64 * fpp) as i64 };
                self.drag = Drag::Zone { anchor: snap(raw_frame_at(origin.x), &magnets(project, Some(self.playhead), &[]), thr), head: self.playhead };
            } else if regions.is_none() {
                let hit = block_at(origin);
                // A press on one of several selected blocks moves them all: the selection must stay.
                let group = hit.is_some_and(|h| selected_blocks(project, &self.sel).contains(&h)) && self.sel.len() > 1;
                if !group && let Some(t) = lane_at(origin.y) {
                    self.pick(project, t);
                }
                self.drag = match (fade_hit(origin), edge_hit(origin), hit) {
                    (Some((track, idx, out)), ..) => Drag::Fade { track, idx, out },
                    (_, Some((track, idx, left)), _) if can_edit => {
                        let b = &project.tracks[track].blocks[idx];
                        let edge = if left { b.offset } else { b.end() };
                        Drag::Edge { track, idx, left, grab: raw_frame_at(origin.x) as i64 - edge as i64, to: edge }
                    }
                    (_, _, Some(h)) if line_hit(origin) == Some(h) => Drag::Volume { track: h.0, idx: h.1 },
                    (_, _, Some((track, idx))) if can_edit => {
                        let b = &project.tracks[track].blocks[idx];
                        // The block is selected (alone, unless it is one of several selected blocks that move together).
                        if !group {
                            self.sel = vec![(project.tracks[track].id, b.offset..b.end())];
                        }
                        Drag::Block { track, idx, grab: at - b.offset.min(at), to: b.offset, dest: Some(track), group, copy: ui.input(|i| i.modifiers.alt), stuck: None, skip: None }
                    }
                    _ => {
                        let base = if ui.input(|i| i.modifiers.ctrl) { std::mem::take(&mut self.sel) } else { Vec::new() };
                        self.sel.clear();
                        Drag::Marquee { frame: raw_frame_at(origin.x), y: origin.y - lanes.top() + sy, base }
                    }
                };
            }
        }
        if let Some(p) = pointer
            && resp.dragged_by(PointerButton::Primary)
        {
            // Auto-scroll only with the pointer inside the lanes (or the ruler), within AUTO_SCROLL_PX of the left or right edge.
            let in_lanes = lanes.contains(p);
            let edge = if in_lanes || ruler.contains(p) { past(p.x, x0 + AUTO_SCROLL_PX, x0 + self.width - AUTO_SCROLL_PX) } else { 0.0 };
            if edge != 0.0 && matches!(self.drag, Drag::Zone { .. } | Drag::Marquee { .. } | Drag::Block { .. } | Drag::Edge { .. }) {
                self.view.start += edge as f64 * fpp;
                ui.ctx().request_repaint();
            }
            // Up and down too: the tracks above and below come under a held block or rectangle.
            let edge = if in_lanes { past_y(p.y) } else { 0.0 };
            if edge != 0.0 && max_scroll > 0.0 && matches!(self.drag, Drag::Marquee { .. } | Drag::Block { .. }) {
                self.scroll_y = (self.scroll_y + edge).clamp(0.0, max_scroll);
                ui.ctx().request_repaint();
            }
            let at = frame_at(p.x.clamp(x0, x0 + self.width));
            match &mut self.drag {
                // Past the end of the song too, as a click in the ruler.
                Drag::Head => self.playhead = raw_frame_at(p.x.clamp(x0, x0 + self.width)),
                Drag::Zone { anchor, head } => {
                    let a = *anchor;
                    let thr = if ui.input(|i| i.modifiers.alt) { -1 } else { (SNAP_PX as f64 * fpp) as i64 };
                    let at = snap(raw_frame_at(p.x.clamp(x0, x0 + self.width)), &magnets(project, Some(*head), &[]), thr);
                    self.zone = Some(a.min(at)..a.max(at)).filter(|r| !r.is_empty());
                    self.playhead = a.min(at);
                }
                Drag::Marquee { frame, y, base } => {
                    let (f, y) = (*frame, *y);
                    let cy = p.y - lanes.top() + sy;
                    let mut sel = base.clone();
                    sel.extend(blocks_in(project, &tops, f.min(at)..f.max(at), y.min(cy)..y.max(cy)).into_iter().filter(|s| !base.contains(s)));
                    self.sel = sel;
                    self.follow_sel();
                }
                Drag::Block { track, idx, grab, to, dest, group, copy, stuck, skip } => {
                    self.over_sound = !*group && self.sound_rect.contains(p);
                    // Outside the lanes the block stays where it was last; over the sound panel it is hidden.
                    if in_lanes {
                        let raw = raw_frame_at(p.x).saturating_sub(*grab);
                        *dest = match dest_at(p.y) {
                            Some(lane) if *group && lane < n => Some(group_dest(&selected_blocks(project, &self.sel), *track, lane, n)),
                            None if *group => Some(*track),
                            lane => lane,
                        };
                        *to = raw;
                        // Magnetic edges (Alt: off): the moved span's outer edges stick to `magnets`.
                        let magnetic = dest.is_some() && !ui.input(|i| i.modifiers.alt);
                        // Out of the snap zone of the edge it got free from: coming back sticks again.
                        if skip.is_some_and(|k| (raw as f64 - k as f64).abs() > SNAP_PX as f64 * fpp) {
                            *skip = None;
                        }
                        if !magnetic {
                            *stuck = None;
                        } else if let Some(s) = *stuck {
                            if (raw as f64 - s as f64).abs() <= UNSNAP_PX as f64 * fpp {
                                *to = s;
                            } else {
                                (*stuck, *skip) = (None, Some(s));
                            }
                        }
                        if stuck.is_none() && magnetic && let Some(anchor) = project.tracks.get(*track).and_then(|t| t.blocks.get(*idx)).map(|b| b.offset as i64) {
                            let picks = if *group { selected_blocks(project, &self.sel) } else { vec![(*track, *idx)] };
                            let span = picks.iter().fold((i64::MAX, i64::MIN), |(lo, hi), &(t, i)| {
                                let b = &project.tracks[t].blocks[i];
                                (lo.min(b.offset as i64 - anchor), hi.max(b.end() as i64 - anchor))
                            });
                            // The click that selected a block put the playhead in it: it would hold the block where it is.
                            let inside = picks.iter().any(|&(t, i)| (project.tracks[t].blocks[i].offset..=project.tracks[t].blocks[i].end()).contains(&self.playhead));
                            let to_edges = magnets(project, (!inside).then_some(self.playhead), if *copy { &[] } else { &picks[..] });
                            if let Some(s) = snap_to(raw, span, &to_edges, (SNAP_PX as f64 * fpp) as i64, *skip) {
                                (*stuck, *to) = (Some(s), s);
                            }
                        }
                    } else if self.over_sound {
                        *dest = None;
                    }
                }
                // Past the end of the song too: the last block can be made longer.
                Drag::Edge { track, idx, grab, to, .. } => {
                    let thr = if ui.input(|i| i.modifiers.alt) { -1 } else { (SNAP_PX as f64 * fpp) as i64 };
                    let raw = (raw_frame_at(p.x.clamp(x0, x0 + self.width)) as i64 - *grab).max(0) as u64;
                    *to = snap(raw, &magnets(project, Some(self.playhead), &[(*track, *idx)]), thr);
                }
                Drag::Volume { track, idx } => {
                    if let Some(b) = project.tracks.get(*track).and_then(|t| t.blocks.get(*idx)) {
                        let db = vol_db(lane_y(*track), lane_h(*track), p.y);
                        if db != block_db(b) {
                            events.push(Event::Block { track: *track, idx: *idx, act: bubble::Act::Set { key: VOL_KEY, param: 0, value: db } });
                        }
                    }
                }
                Drag::Fade { track, idx, out } => {
                    if let Some(b) = project.tracks.get(*track).and_then(|t| t.blocks.get(*idx)) {
                        let (fin, fout) = block_fades(b);
                        let (own, other, key) = if *out { (fout, fin, "fade-out") } else { (fin, fout, "fade-in") };
                        let dist = if *out { x_of(b.end() as f64) - FADE_INSET - p.x } else { p.x - x_of(b.offset as f64) - FADE_INSET };
                        // Never past the block, and the other fade stays where it is.
                        let frames = ((dist.max(0.0) as f64 * fpp) as u64).min(b.len - other);
                        if frames != own {
                            events.push(Event::Block { track: *track, idx: *idx, act: bubble::Act::Set { key, param: 0, value: frames as f32 / project.sample_rate as f32 } });
                        }
                    }
                }
                Drag::None => {}
            }
        }
        // Alt+Tab in the middle of a drag: the release may go to the other window. The gesture stops here: a block goes back, a level set so far is kept.
        if ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::WindowFocused(false)))) {
            match std::mem::replace(&mut self.drag, Drag::None) {
                Drag::Volume { track, idx } | Drag::Fade { track, idx, .. } => events.push(Event::Block { track, idx, act: bubble::Act::End }),
                Drag::Head => events.push(Event::Seek(self.playhead)),
                _ => {}
            }
        }
        // The drag state stays until the preview below is drawn, so the release frame already shows the block at its new place.
        let released = resp.drag_stopped();
        if released && let Drag::Block { track, idx, to, dest: Some(d), copy, group, .. } = self.drag
            && d == n
        {
            // Under the last track: the block (or the whole selection) goes into a new track.
            let picks = if group { selected_blocks(project, &self.sel) } else { vec![(track, idx)] };
            events.push(Event::ToNewTrack { picks, delta: to as i64 - project.tracks[track].blocks[idx].offset as i64, copy });
        } else if released && let Drag::Block { track, idx, to, dest, group: true, copy, .. } = self.drag {
            events.push(Event::MoveGroup { lanes: dest.map_or(0, |d| d as i64 - track as i64), delta: to as i64 - project.tracks[track].blocks[idx].offset as i64, copy });
        } else if released && let Drag::Block { track, idx, to, dest: Some(dest), copy, .. } = self.drag {
            events.push(Event::MoveBlock { track, idx, dest, to, copy });
        }
        if released && self.over_sound && let Drag::Block { track, idx, .. } = self.drag {
            events.push(Event::BlockToSound { track, idx });
        }
        if released && matches!(self.drag, Drag::Head) {
            events.push(Event::Seek(self.playhead));
        }
        if released && let Drag::Edge { track, idx, left, to, .. } = self.drag {
            events.push(Event::TrimBlock { track, idx, left, to });
        }
        if released && let Drag::Volume { track, idx } | Drag::Fade { track, idx, .. } = self.drag {
            events.push(Event::Block { track, idx, act: bubble::Act::End });
        }
        let in_bubble = self.bubble.as_ref().zip(ui.input(|i| i.pointer.hover_pos())).is_some_and(|(b, p)| b.covers(p));
        if let Some(g) = self.ghost.as_ref().filter(|g| g.track < n) {
            let r = Rect::from_x_y_ranges(x_of(g.at as f64)..=x_of((g.at + g.len) as f64), lane_y(g.track) + 3.0..=lane_y(g.track) + lane_h(g.track) - 3.0);
            let color = theme::track(project.tracks[g.track].color);
            let p = ui.painter_at(lanes);
            p.rect_filled(r, 4, color.gamma_multiply(0.12));
            let corners = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
            p.extend(egui::Shape::dashed_line(&corners, egui::Stroke::new(1.5, color), 5.0, 4.0));
            let (lo, hi) = g.notes.iter().fold((127, 0), |(lo, hi), n| (lo.min(n.2), hi.max(n.2)));
            let band = r.shrink2(vec2(2.0, r.height() * 0.22));
            for &(start, len, key) in &g.notes {
                let y = band.bottom() - (key.saturating_sub(lo)) as f32 / (hi.saturating_sub(lo)).max(12) as f32 * band.height();
                p.hline(x_of((g.at + start) as f64)..=x_of((g.at + start + len) as f64).max(x_of((g.at + start) as f64) + 3.0), y - 6.0, egui::Stroke::new(3.0, color.gamma_multiply(0.75)));
            }
            let secs = (g.len as f64 / project.sample_rate.max(1) as f64).ceil() as u64;
            p.text(r.right_bottom() - vec2(10.0, 16.0), egui::Align2::RIGHT_CENTER, format!("{}:{:02}", secs / 60, secs % 60), egui::FontId::proportional(12.0), TEXT_QUIET);
            // The button stays in view, and whole even on a block shorter than it.
            let b = Rect::from_min_size(pos2((r.left() + 8.0).max(x0 + 4.0), r.bottom() - 30.0), vec2(110.0, 26.0));
            let keep = ui.interact(b.intersect(lanes), ui.make_persistent_id("keep"), egui::Sense::click());
            keep.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Keep"));
            p.rect_filled(b, 5, if keep.hovered() { theme::mix(color, Color32::WHITE, 0.2) } else { color });
            p.text(b.left_center() + vec2(12.0, 0.0), egui::Align2::LEFT_CENTER, "Keep", semibold(14.0), dark(color));
            let enter = Rect::from_min_size(pos2(b.right() - 56.0, b.top() + 5.0), vec2(48.0, 16.0));
            p.rect_filled(enter, 3, egui::Color32::from_black_alpha(40));
            p.text(enter.center(), egui::Align2::CENTER_CENTER, "Enter", egui::FontId::proportional(11.0), dark(color));
            if keep.clicked() {
                events.push(Event::Keep);
            }
        }
        if ui.rect_contains_pointer(rect) && !in_bubble {
            self.wheel(ui, x0, view_len, project.sample_rate, max_scroll);
        }
        // Thin thumb on the right when the tracks overflow.
        let thumb = (max_scroll > 0.0).then(|| {
            let h = (lanes.height() * lanes.height() / content_h).max(24.0);
            let y = lanes.top() + self.scroll_y / max_scroll * (lanes.height() - h);
            Rect::from_min_size(pos2(rect.right() - 10.0, y), vec2(6.0, h))
        });
        if let Some(r) = thumb {
            let t = ui.interact(r.expand2(vec2(2.0, 0.0)), ui.make_persistent_id("wave-scroll"), Sense::drag());
            if t.dragged() {
                self.scroll_y = (self.scroll_y + t.drag_delta().y * max_scroll / (lanes.height() - r.height()).max(1.0)).clamp(0.0, max_scroll);
            }
        }

        if let Some(bub) = &mut self.bubble {
            let at = project.track_index(bub.track).and_then(|t| {
                let b = project.tracks[t].blocks.iter().find(|b| b.offset == bub.offset)?;
                Some(Rect::from_min_max(pos2(x_of(b.offset as f64), lane_y(t)), pos2(x_of(b.end() as f64), lane_y(t) + lane_h(t))).intersect(lanes))
            });
            let shown = bub.show(ui.ctx(), project, at.unwrap_or(Rect::NOTHING), can_edit, &self.shortcuts);
            // Read now: an act that closes the bubble still knows its blocks.
            let picks = bub.picks(project);
            events.extend(shown.acts.into_iter().map(|(track, idx, act)| if picks.len() > 1 { Event::Bubble { picks: picks.clone(), act } } else { Event::Block { track, idx, act } }));
            if !shown.open {
                self.bubble = None;
            }
        }

        // Drawing (with the block drag previewed; nothing is committed until release). The block is
        // shown where it lands; outside the lanes it floats under the mouse.
        let mut preview;
        let mut floating = None;
        // The selection and selected track as the drop will leave them (drawn only; the drop commits it).
        let mut shown: Option<(Selection, Option<usize>)> = None;
        let project = match self.drag {
            Drag::Block { track, idx, to, group: true, copy, dest, .. } if dest != Some(n) && project.tracks.get(track).is_some_and(|t| idx < t.blocks.len()) => {
                let picks = selected_blocks(project, &self.sel);
                let by = to as i64 - project.tracks[track].blocks[idx].offset as i64;
                match edit::move_group(project, &picks, dest.map_or(0, |d| d as i64 - track as i64), by, copy) {
                    Some((e, landed)) => {
                        // As `follow_sel` will leave it.
                        let on = if landed.iter().any(|s| s.0 == self.track) { None } else { e.project.track_index(landed[0].0) };
                        shown = Some((landed, on));
                        preview = e.project;
                        preview.give_colors(); // a lane the move adds: already in the colour it will have
                        &preview
                    }
                    None => project,
                }
            }
            Drag::Block { track, idx, to, dest, copy, .. } if project.tracks.get(track).is_some_and(|t| idx < t.blocks.len()) => {
                let b = project.tracks[track].blocks[idx].clone();
                let landed = dest.and_then(|d| edit::move_block_to(project, track, idx, d, to, copy));
                match landed {
                    // The preview is the result itself.
                    Some((e, landed)) => {
                        shown = Some((landed.clone(), e.project.track_index(landed[0].0)));
                        preview = e.project;
                        preview.give_colors();
                        &preview
                    }
                    None => {
                        if dest != Some(track) {
                            floating = Some(Track { color: project.tracks[track].color, ..Track::new("", vec![Block { offset: to, ..b }]) });
                        }
                        project
                    }
                }
            }
            Drag::Edge { track, idx, left, to, .. } => match edit::trim_block(project, track, idx, left, to) {
                Some(e) => {
                    shown = Some((sel_after_trim(project, &e.project, &self.sel, track, idx), None));
                    preview = e.project;
                    &preview
                }
                None => project,
            },
            _ => project,
        };
        // The lanes as drawn: the block in hand may land on a track of its own.
        let (n, tops) = (project.tracks.len(), self.tops(project));
        let lane_y = |i: usize| lanes.top() + tops[i] - sy;
        let lane_h = |i: usize| tops[i + 1] - tops[i];
        if released {
            self.drag = Drag::None;
        }
        if !matches!(self.drag, Drag::Block { .. }) {
            self.over_sound = false;
        }
        // The block whose volume line is held or under the mouse (computed once: the lanes and the cursor both use it).
        let hot = match self.drag {
            Drag::Volume { track, idx } => Some((track, idx)),
            Drag::None => pointer.filter(|p| !head_hit(*p)).and_then(line_hit),
            _ => None,
        };
        let fade_hot = match self.drag {
            Drag::Fade { .. } => true,
            Drag::None => pointer.filter(|p| !head_hit(*p)).and_then(fade_hit).is_some(),
            _ => false,
        };
        self.edge = match self.drag {
            Drag::Edge { track, idx, left, .. } => Some((track, idx, left)),
            Drag::None if can_edit && regions.is_none() && live.is_none() && self.heads.grab.is_none() => pointer.filter(|p| !head_hit(*p)).and_then(edge_hit),
            _ => None,
        };
        match (&self.drag, pointer.and_then(block_at)) {
            _ if panning => ui.ctx().set_cursor_icon(CursorIcon::Grabbing),
            (Drag::Head, _) => ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal),
            (Drag::None, _) if live.is_none() && pointer.is_some_and(head_hit) => ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal),
            (Drag::Block { .. }, _) if self.over_sound => ui.ctx().set_cursor_icon(CursorIcon::Copy),
            (Drag::Block { .. }, _) if floating.is_some() => ui.ctx().set_cursor_icon(CursorIcon::NoDrop),
            (Drag::Block { .. }, _) => ui.ctx().set_cursor_icon(CursorIcon::Grabbing),
            _ if self.edge.is_some() || fade_hot => ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal),
            _ if hot.is_some() => ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical),
            (Drag::None, Some(_)) if can_edit && regions.is_none() => ui.ctx().set_cursor_icon(CursorIcon::Grab),
            _ => {}
        }
        let cur = shown.as_ref().and_then(|s| s.1).unwrap_or_else(|| self.track_index(project));
        let sel = shown.map_or_else(|| self.sel.clone(), |s| s.0);
        p.vline(x0 - 0.5, rect.y_range(), Stroke::new(1.0, BORDER));
        p.rect_filled(ruler, 0, PAGE);
        if let Some(z) = &self.zone {
            p.rect_filled(Rect::from_x_y_ranges(x_of(z.start as f64).max(x0)..=x_of(z.end as f64).min(rect.right()), ruler.y_range()), 0, TEXT.gamma_multiply(0.2));
        }
        draw_ruler(&ui.painter_at(ruler), ruler, x0, self.width, start, fpp, project.sample_rate);
        let lp = ui.painter_at(lanes);
        let visible = |x: &Range<f32>| x.end >= x0 && x.start <= rect.right();
        for (i, track) in project.tracks.iter().enumerate() {
            let (top, h) = (lane_y(i), lane_h(i));
            if top > lanes.bottom() || top + h < lanes.top() {
                continue;
            }
            let lane = Rect::from_x_y_ranges(x0..=rect.right(), top..=top + h);
            if i == cur {
                lp.rect_filled(lane, 0, TEXT.gamma_multiply(0.035));
            }
            lp.hline(lane.x_range(), lane.bottom() - 0.5, Stroke::new(1.0, SEPARATOR));
            let fade = |c: Color32| if project.audible(i) { c } else { theme::mix(c, CANVAS, 0.62) };
            let col = theme::track(track.color);
            let (b_top, b_bot) = (top + 2.0, top + h - 3.0);
            let wave_top = b_top + BLOCK_STRIP_H;
            for b in &track.blocks {
                let (bx0, bx1) = (x_of(b.offset as f64), x_of(b.end() as f64));
                if visible(&(bx0..bx1)) {
                    let dot = handle_x(b, false).filter(|_| b.notes().is_none() && !b.source.is_missing());
                    let selected = regions.is_none() && sel.iter().any(|s| s.0 == track.id && s.1.start <= b.offset && s.1.end >= b.end());
                    draw_block_box(&lp, Rect::from_x_y_ranges(bx0..=bx1, b_top..=b_bot), b, x0, dot, col, selected, fade);
                }
            }
            // The selected blocks of this lane, left to right.
            let mut mine: Vec<Range<f32>> = sel.iter().filter(|s| s.0 == track.id).map(|s| x_of(s.1.start as f64)..x_of(s.1.end as f64)).collect();
            mine.sort_by(|a, b| a.start.total_cmp(&b.start));
            // Where this lane's waveform is drawn lighter: the selection, or the selected regions on screen.
            let picked: Vec<Range<f32>> = match &regions {
                Some(rg) => rg.ranges.iter().zip(rg.on).filter(|((t, _), on)| (*t == i || *t == EVERY_TRACK) && **on).map(|((_, r), _)| region_x(r)).filter(visible).collect(),
                None => mine.clone(),
            };
            // A selected time that is not just one block is washed and edged (a whole block says it with its own colours).
            let partial: Vec<Range<f32>> = sel.iter().filter(|s| s.0 == track.id && !track.blocks.iter().any(|b| s.1 == (b.offset..b.end()))).map(|s| x_of(s.1.start as f64)..x_of(s.1.end as f64)).collect();
            for s in &partial {
                lp.rect_filled(Rect::from_x_y_ranges(s.start.max(x0)..=s.end.min(rect.right()), wave_top..=lane.bottom() - 1.0), 0, col.gamma_multiply(0.2));
            }
            if let Some(rg) = &regions {
                for ((t, r), on) in rg.ranges.iter().zip(rg.on) {
                    let x = region_x(r);
                    if (*t != i && *t != EVERY_TRACK) || !visible(&x) {
                        continue;
                    }
                    let box_ = Rect::from_x_y_ranges(x.start..=x.end, wave_top..=b_bot);
                    if *on {
                        lp.rect_filled(box_, 0, col.gamma_multiply(0.38));
                    }
                    lp.rect_stroke(box_, 0, Stroke::new(1.0, col), egui::StrokeKind::Inside);
                }
            }
            // Stereo: one merged wave, or L and R lanes once the track is tall enough (never for a mono track).
            let rows: Vec<(Option<usize>, Range<f32>)> = if project.channels == 2 && h >= LR_H && track.blocks.iter().any(|b| b.notes().is_none() && !b.source.peaks.dual_mono) {
                let m = (wave_top + b_bot) / 2.0;
                vec![(Some(0), wave_top..m), (Some(1), m..b_bot)]
            } else {
                vec![(None, wave_top..b_bot)]
            };
            let (plain, lit) = (theme::block_tones(col, false), theme::block_tones(col, true));
            let waves = (plain.wave.map(fade), lit.wave.map(fade));
            let colors = (fade(col), theme::light(col));
            let notes = (fade(plain.note), fade(lit.note));
            for (ch, ys) in &rows {
                let y_of = wave_y(ys.clone());
                if fpp >= 1.0 {
                    draw_columns(&lp, track, x0, self.width, start, fpp, &y_of, waves, &picked, *ch);
                } else {
                    draw_samples(&lp, track, x0, self.width, start, fpp, &y_of, colors, &picked, ys.clone(), *ch);
                }
                if let Some(c) = ch {
                    lp.text(pos2(x0 + 6.0, ys.start + 2.0), egui::Align2::LEFT_TOP, if *c == 0 { "L" } else { "R" }, FontId::proportional(11.0), FAINT);
                    if *c == 1 {
                        lp.hline(lane.x_range(), ys.start, Stroke::new(1.0, SEPARATOR));
                    }
                }
            }
            draw_notes(&lp, track, x0, self.width, start, fpp, wave_top..b_bot, notes, &picked);
            // A cut: two blocks that touch get a dark seam, over the waveform, so they do not read as one.
            for pair in track.blocks.windows(2).filter(|w| w[0].end() == w[1].offset) {
                let (xl, x, xr) = (x_of(pair[0].offset as f64), x_of(pair[1].offset as f64), x_of(pair[1].end() as f64));
                let w = SEAM_W.min((x - xl).min(xr - x)).max(1.0);
                if visible(&(x..x)) {
                    lp.rect_filled(Rect::from_x_y_ranges(x - w / 2.0..=x + w / 2.0, b_top..=b_bot), 0, PAGE);
                }
            }
            // Each block's volume line, with its dB while it is hovered or dragged.
            for (bi, b) in track.blocks.iter().enumerate().filter(|(_, b)| b.notes().is_none() && !b.source.is_missing()) {
                let (bx0, bx1) = (x_of(b.offset as f64).max(x0), x_of(b.end() as f64).min(rect.right()));
                if bx0 >= bx1 {
                    continue;
                }
                let (db, y) = (block_db(b), vol_y(top, h, block_db(b)));
                let busy = hot == Some((i, bi));
                let color = if b.fx.as_ref().is_some_and(|f| f.mix.volume_db.is_some()) || busy { TEXT_QUIET } else { TEXT_QUIET.gamma_multiply(0.55) };
                lp.hline(bx0..=bx1, y, Stroke::new(if busy { 2.0 } else { 1.0 }, color));
                if busy && let Some(p) = pointer {
                    let at = pos2(p.x.clamp(bx0 + 4.0, (bx1 - 4.0).max(bx0 + 4.0)), (y - 4.0).max(wave_top + 8.0));
                    let g = lp.layout_no_wrap(format!("{db:+.1} dB"), FontId::proportional(11.0), TEXT);
                    let r = egui::Align2::LEFT_BOTTOM.anchor_size(at, g.size());
                    lp.rect_filled(r.expand(2.0), 2, PAGE.gamma_multiply(0.85));
                    lp.galley(r.min, g, TEXT);
                }
                // The fades: a slope from the block's foot up to the line, and a handle in the top strip at each end.
                let (fin, fout) = block_fades(b);
                let (l, r) = (x_of(b.offset as f64), x_of(b.end() as f64));
                for (out, fr, edge) in [(false, fin, l), (true, fout, r)] {
                    let Some(hx) = handle_x(b, out) else { continue };
                    let lit = fr > 0 || matches!(self.drag, Drag::Fade { track, idx, out: o } if (track, idx, o) == (i, bi, out));
                    let c = if lit { TEXT_QUIET } else { TEXT_QUIET.gamma_multiply(0.55) };
                    if fr > 0 {
                        lp.line_segment([pos2(edge, b_bot), pos2(edge + if out { -1.0 } else { 1.0 } * (fr as f64 / fpp) as f32, y)], Stroke::new(1.0, c));
                    }
                    if hx >= x0 && hx <= rect.right() {
                        lp.circle_filled(pos2(hx, b_top + BLOCK_STRIP_H / 2.0), 3.0, c);
                    }
                }
            }
            if let Some((_, idx, left)) = self.edge.filter(|e| e.0 == i)
                && let Some(b) = track.blocks.get(idx)
            {
                draw_bracket(&lp, x_of(if left { b.offset } else { b.end() } as f64), left, b_top + BLOCK_STRIP_H, b_bot);
            }
            for x in partial.iter().flat_map(|s| [s.start, s.end]) {
                lp.vline(x, wave_top..=lane.bottom() - 1.0, Stroke::new(1.0, col));
            }
            if let Some(l) = live.as_ref().filter(|l| l.track == i) {
                let y_of = wave_y(wave_top..b_bot);
                draw_live(&lp, l, x0, self.width, start, fpp, &y_of);
                let x = x_of((l.at + l.len) as f64);
                if l.bins.is_empty() {
                    // A take of notes: its block is red, strongest where it is being made.
                    let r = Rect::from_x_y_ranges(x_of(l.at as f64).max(x0)..=x.min(rect.right()), wave_top..=b_bot);
                    if r.width() > 0.0 {
                        let (a, z) = (CLIP.gamma_multiply(0.05), CLIP.gamma_multiply(0.4));
                        let mut m = Mesh::default();
                        for (pt, c) in [(r.left_top(), a), (r.right_top(), z), (r.right_bottom(), z), (r.left_bottom(), a)] {
                            m.colored_vertex(pt, c);
                        }
                        m.add_triangle(0, 1, 2);
                        m.add_triangle(0, 2, 3);
                        lp.add(m);
                    }
                }
                // Silence line where an audio take will grow (a take of notes has none).
                if !l.bins.is_empty() {
                    lp.hline(x..=rect.right() - INSET_R, y_of(0.0), Stroke::new(1.0, BORDER_STRONG));
                }
                lp.vline(x, b_top..=b_bot, Stroke::new(1.5, CLIP));
            }
            if file_over.is_some() && self.drop_into == Some(track.id) {
                lp.rect_filled(lane, 0, TEXT.gamma_multiply(0.04));
                lp.rect_stroke(lane.shrink(1.0), 0, Stroke::new(1.5, TEXT), egui::StrokeKind::Inside);
            }
        }
        // The loop zone, lightly over every lane (the ruler has its own stronger band).
        if let Some(z) = &self.zone {
            let r = Rect::from_x_y_ranges(x_of(z.start as f64).max(x0)..=x_of(z.end as f64).min(rect.right()), lanes.y_range());
            lp.rect_filled(r, 0, TEXT.gamma_multiply(0.07));
            for x in [x_of(z.start as f64), x_of(z.end as f64)].into_iter().filter(|x| (x0..=rect.right()).contains(x)) {
                lp.vline(x, lanes.y_range(), Stroke::new(1.0, TEXT.gamma_multiply(0.35)));
            }
        }
        // The rectangle being drawn.
        if let (Drag::Marquee { frame, y, .. }, Some(pt)) = (&self.drag, pointer) {
            let r = Rect::from_two_pos(pos2(x_of(*frame as f64), lanes.top() + y - sy), pt).intersect(lanes);
            lp.rect_filled(r, 0, TEXT.gamma_multiply(0.08));
            lp.rect_stroke(r, 0, Stroke::new(1.0, TEXT), egui::StrokeKind::Inside);
        }
        // Under the tracks, a file or a block held there: a faint lane outline where the new track will appear.
        let new_lane = file_over.is_some() && self.drop_into.is_none() || matches!(self.drag, Drag::Block { dest: Some(d), .. } if d == n);
        if new_lane {
            lp.rect_stroke(Rect::from_x_y_ranges(x0 + 1.0..=rect.right() - INSET_R, lane_y(n) + 1.0..=lane_y(n) + TRACK_H - 1.0), 0, Stroke::new(1.0, TEXT.gamma_multiply(0.4)), egui::StrokeKind::Inside);
        }
        if let (Some(held), Some(pt)) = (&floating, pointer.filter(|p| lanes.contains(*p))) {
            let (b, col) = (&held.blocks[0], theme::track(held.color));
            let r = Rect::from_x_y_ranges(x_of(b.offset as f64)..=x_of(b.end() as f64), pt.y - BLOCK_STRIP_H / 2.0..=pt.y - BLOCK_STRIP_H / 2.0 + FLOAT_H);
            draw_block_box(&lp, r, b, x0, None, col, false, |c| c);
            if fpp >= 1.0 {
                let y_of = wave_y(r.top() + BLOCK_STRIP_H..r.bottom());
                let waves = theme::block_tones(col, false).wave;
                draw_columns(&lp, held, x0, self.width, start, fpp, &y_of, (waves, waves), &[], None);
            }
            draw_notes(&lp, held, x0, self.width, start, fpp, r.top() + BLOCK_STRIP_H..r.bottom(), (col, col), &[]);
            lp.rect_stroke(r, BLOCK_RADIUS, Stroke::new(1.0, col), egui::StrokeKind::Outside);
        }
        if let Some(s) = slot {
            p.with_clip_rect(Rect::from_min_max(pos2(rect.left(), lanes.top()), rect.max)).hline(rect.x_range(), lane_y(s), Stroke::new(2.0, TEXT));
        }
        if let Some(r) = thumb {
            p.rect_filled(r, 3, BORDER_STRONG);
        }
        if live.is_some() {
            return events;
        }
        let head = head_x;
        if (x0..=rect.right()).contains(&head) {
            let tip = ruler.bottom() - 2.0;
            p.add(egui::Shape::convex_polygon(vec![pos2(head - 5.0, tip - 8.0), pos2(head + 5.0, tip - 8.0), pos2(head, tip)], TEXT, Stroke::NONE));
            p.vline(head, tip..=rect.bottom(), Stroke::new(1.5, TEXT));
        }
        events
    }

    /// Wheel over the lanes: scrolls in time (later when turned down); over the track headers: scrolls the tracks; Ctrl+wheel: zoom at the mouse.
    fn wheel(&mut self, ui: &Ui, x0: f32, len: u64, rate: u32, max_scroll: f32) {
        let (scroll, zoom, vertical, mouse_x) = ui.input(|i| {
            let over_heads = i.pointer.hover_pos().is_some_and(|p| p.x < x0);
            let (mut scroll, mut zoom, mut vertical) = (0.0, 0.0, 0.0);
            for e in &i.events {
                if let egui::Event::MouseWheel { unit, delta, modifiers, .. } = e {
                    let k = match unit {
                        egui::MouseWheelUnit::Point => 1.0,
                        egui::MouseWheelUnit::Line => 50.0,
                        egui::MouseWheelUnit::Page => 400.0,
                    };
                    if modifiers.ctrl {
                        zoom += (delta.x + delta.y) * k;
                    } else if over_heads {
                        // Over a rail the wheel turns it, as over a knob.
                        vertical += if self.heads.on_rail { 0.0 } else { delta.y * k };
                    } else {
                        scroll += (delta.x + delta.y) * k;
                    }
                }
            }
            (scroll, zoom, vertical, i.pointer.hover_pos().map_or(x0, |p| p.x))
        });
        self.scroll_y = (self.scroll_y - vertical).clamp(0.0, max_scroll);
        if scroll != 0.0 || zoom != 0.0 {
            self.stop_following();
        }
        if scroll != 0.0 {
            // Wheel down (negative) moves later in time.
            self.view.start -= scroll as f64 * 2.0 * self.view.fpp;
        }
        if zoom != 0.0 {
            self.zoom(zoom as f64 / 50.0, mouse_x, x0, len, rate);
        }
        self.clamp(len, rate);
    }

    /// `notches` in (or out, negative) around the frame under `mouse_x`; over the headers, around the left edge.
    fn zoom(&mut self, notches: f64, mouse_x: f32, x0: f32, len: u64, rate: u32) {
        let dx = (mouse_x - x0).clamp(0.0, self.width) as f64;
        let (x, at) = match self.zoom_at {
            Some((x, at, v)) if (x - mouse_x).abs() < 2.0 && v == self.view => (x, at),
            _ => {
                let at = self.view.start + dx * self.view.fpp;
                // In the empty part right of a song seen whole: the song's end.
                (mouse_x, if self.view.start <= 0.0 { at.min(len as f64) } else { at })
            }
        };
        self.view.fpp *= 0.8f64.powf(notches);
        self.clamp(len, rate);
        self.view.start = at - dx * self.view.fpp;
        self.clamp(len, rate);
        self.zoom_at = Some((x, at, self.view));
    }
}

/// The lane under content height `y` (0 = top of the first lane) from the lane tops; `None` above or below the tracks.
fn lane_index(tops: &[f32], y: f32) -> Option<usize> {
    let k = tops.partition_point(|t| *t <= y);
    (k >= 1 && k < tops.len()).then(|| k - 1)
}

/// What a double-click at frame `at` selects: the block under it, or the gap around it (from the
/// end of the block before, or 0, to the next block). `None` past the last block.
fn span_at(t: &Track, at: u64) -> Option<Range<u64>> {
    if let Some(b) = t.blocks.iter().find(|b| b.offset <= at && at < b.end()) {
        return Some(b.offset..b.end());
    }
    let next = t.blocks.iter().find(|b| b.offset > at)?;
    Some(t.blocks.iter().rev().find(|b| b.end() <= at).map_or(0, |b| b.end())..next.offset)
}

/// Sample value to y in the band `ys` (full scale near its edges).
fn wave_y(ys: Range<f32>) -> impl Fn(f32) -> f32 {
    let (mid, half) = ((ys.start + ys.end) / 2.0, (ys.end - ys.start) / 2.0 * AMP);
    move |v| mid - v.clamp(-1.0, 1.0) * half
}

/// A block's rounded background and its title band with the file name, in the track's colour `col`.
#[allow(clippy::too_many_arguments)]
fn draw_block_box(p: &egui::Painter, r: Rect, b: &Block, x0: f32, dot: Option<f32>, col: Color32, selected: bool, fade: impl Fn(Color32) -> Color32) {
    let tones = theme::block_tones(col, selected);
    // A block far wider than the screen: its corners stay precise just outside it.
    let r = Rect::from_x_y_ranges(r.left().max(p.clip_rect().left() - 8.0)..=r.right().min(p.clip_rect().right() + 8.0), r.y_range());
    p.rect_filled(r, BLOCK_RADIUS, fade(tones.body));
    let strip = Rect::from_min_size(r.min, vec2(r.width(), BLOCK_STRIP_H));
    p.rect_filled(strip, CornerRadius { nw: BLOCK_RADIUS, ne: BLOCK_RADIUS, sw: 0, se: 0 }, fade(tones.band));
    if selected {
        p.rect_stroke(r, BLOCK_RADIUS, Stroke::new(1.5, fade(theme::block_edge(col))), egui::StrokeKind::Inside);
    }
    if b.source.is_missing() {
        // No waveform: a hatched body with a red dashed edge, and "Missing" at the right of the strip.
        let body = Rect::from_min_max(pos2(r.left(), strip.bottom()), r.max);
        let vis = body.intersect(p.clip_rect());
        if vis.is_positive() {
            let hp = p.with_clip_rect(vis);
            let mut x = (vis.left() / 8.0).floor() * 8.0 - vis.height();
            while x < vis.right() {
                hp.line_segment([pos2(x, vis.bottom()), pos2(x + vis.height(), vis.top())], Stroke::new(1.0, fade(CLIP.gamma_multiply(0.18))));
                x += 8.0;
            }
        }
        dashed_rect(p, body.shrink(0.5), fade(CLIP.gamma_multiply(0.6)));
        if strip.width() > 110.0 {
            p.with_clip_rect(strip.intersect(p.clip_rect())).text(pos2(strip.right() - 6.0, strip.center().y), egui::Align2::RIGHT_CENTER, "Missing", semibold(11.0), fade(CLIP));
        }
    }
    if strip.width() > 60.0 {
        let name = b.label();
        let mut label_x = strip.left().max(x0) + 8.0;
        // Cut with "…" before the strip's right edge (the seam, when another block follows).
        let font = semibold(11.0);
        let width = |s: &str| p.layout_no_wrap(s.to_owned(), font.clone(), Color32::WHITE).size().x;
        // A name the fade handle's dot would cover starts after it.
        if let Some(d) = dot.filter(|d| *d + 4.0 > label_x && *d - 4.0 < label_x + width(&name)) {
            label_x = d + 7.0;
        }
        let room = strip.right() - 6.0 - label_x;
        let mut name = name;
        if width(&name) > room {
            while !name.is_empty() && width(&format!("{name}…")) > room {
                name.pop();
            }
            name.push('…');
        }
        let tag_x = label_x + width(&name) + 6.0;
        let clip = strip.shrink2(vec2(4.0, 0.0)).intersect(p.clip_rect());
        p.with_clip_rect(clip).text(pos2(label_x, strip.center().y), egui::Align2::LEFT_CENTER, name, font, fade(tones.name));
        if b.fx.as_ref().is_some_and(|f| !f.is_empty()) && tag_x + 14.0 < strip.right() {
            p.with_clip_rect(clip).text(pos2(tag_x, strip.center().y), egui::Align2::LEFT_CENTER, "fx", semibold(11.0), fade(tones.name.gamma_multiply(0.7)));
        }
    }
}

/// A small bracket on a block edge: `[` for the left edge, `]` for the right one.
fn draw_bracket(p: &egui::Painter, x: f32, left: bool, top: f32, bottom: f32) {
    let s = Stroke::new(2.0, TEXT);
    let dx = if left { 5.0 } else { -5.0 };
    p.vline(x, top..=bottom, s);
    for y in [top, bottom] {
        p.hline(x..=x + dx, y, s);
    }
}

fn dashed_rect(p: &egui::Painter, r: Rect, color: Color32) {
    let pts = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
    p.extend(egui::Shape::dashed_line(&pts, Stroke::new(1.0, color), 5.0, 4.0));
}

/// One vertical bar per pixel column from the peak columns of each visible block.
#[allow(clippy::too_many_arguments)]
fn draw_columns(p: &egui::Painter, track: &Track, x0: f32, width: f32, start: f64, fpp: f64, y_of: &dyn Fn(f32) -> f32, (base, hot): ([Color32; 3], [Color32; 3]), picked: &[Range<f32>], ch: Option<usize>) {
    let mut mesh = Mesh::default();
    let view_end = start + width as f64 * fpp;
    for b in &track.blocks {
        let (s, e) = ((b.offset as f64).max(start), (b.end() as f64).min(view_end));
        if s >= e || b.source.is_missing() || b.notes().is_some() {
            continue;
        }
        let env = b.env();
        // Where the audio of the block's own range ends and what an echo or reverb added begins.
        let tail_at = b.source.fx_key.as_ref().map(|k| Geo::of(k, b.source.len())).filter(|g| g.tail() > 0).map(|g| b.offset as f64 + g.body as f64 - b.start as f64);
        let px0 = ((s - start) / fpp).floor();
        let px1 = ((e - start) / fpp).ceil();
        let n = (px1 - px0) as usize;
        let f0 = (start + px0 * fpp).max(b.offset as f64) as u64;
        let f1 = ((start + px1 * fpp) as u64).min(b.end()).max(f0 + 1);
        let block = Track::new("", vec![b.clone()]);
        let tones = peaks::columns(&block, f0..f1, n, ch, true);
        for (j, ((mn, mx), (mid, high))) in peaks::columns(&block, f0..f1, n, ch, false).into_iter().zip(tones).enumerate() {
            let x = x0 + px0 as f32 + j as f32;
            let frame = start + (px0 + j as f64 + 0.5) * fpp;
            let colors = if in_ranges(picked, x + 0.5) { hot } else { base };
            let dim = |c: Color32| if tail_at.is_some_and(|t| frame >= t) { c.gamma_multiply(0.45) } else { c };
            let g = if env.is_flat() { 1.0 } else { env.at((frame - b.offset as f64) as i64) };
            column(&mut mesh, x, mn * g, mx * g, dim(colors[0]), y_of);
            // Inside it, what stays without the lows, then the highs.
            for (peak, color) in [(-mid, colors[1]), (high, colors[2])] {
                column(&mut mesh, x, mn.max(-peak).min(mx) * g, mx.min(peak).max(mn) * g, dim(color), y_of);
            }
        }
        if let Some(t) = tail_at.filter(|t| (s..e).contains(t)) {
            let x = x0 + ((t - start) / fpp) as f32;
            let pts = [pos2(x, y_of(1.0)), pos2(x, y_of(-1.0))];
            p.extend(egui::Shape::dashed_line(&pts, Stroke::new(1.0, base[1].gamma_multiply(0.7)), 3.0, 3.0));
        }
    }
    p.add(mesh);
}

/// True if `x` is in one of the sorted, non-overlapping `ranges`.
fn in_ranges(ranges: &[Range<f32>], x: f32) -> bool {
    let i = ranges.partition_point(|r| r.end <= x);
    ranges.get(i).is_some_and(|r| r.contains(&x))
}

/// The notes of the take blocks as small dashes: height = pitch within the block's own range of notes,
/// length = duration. Read-only: no waveform for a take.
#[allow(clippy::too_many_arguments)]
fn draw_notes(p: &egui::Painter, track: &Track, x0: f32, width: f32, start: f64, fpp: f64, ys: Range<f32>, (base, hot): (Color32, Color32), picked: &[Range<f32>]) {
    const DASH_H: f32 = 3.0;
    let view_end = start + width as f64 * fpp;
    for b in &track.blocks {
        let Some(n) = b.notes() else { continue };
        // A note's frame in its take as a frame of the timeline: under effects the audio is a cache, which may be faster or reversed.
        let geo = b.fx.as_ref().zip(b.source.fx_key.as_ref()).map(|(f, k)| (f.dry_start, Geo::of(k, b.source.len())));
        let at = |x: u64| -> i64 {
            match &geo {
                Some((ds, g)) => b.offset as i64 + g.from_dry(x.saturating_sub(*ds)) as i64 - b.start as i64,
                None => b.offset as i64 + x as i64 - b.start as i64,
            }
        };
        let (own, end) = (b.offset as i64, b.end() as i64);
        let shown: Vec<_> = n.notes.iter().filter(|x| {
            let (a, c) = (at(x.start), at(x.start + x.len));
            a.max(c) > own && a.min(c) < end
        }).collect();
        let (Some(lo), Some(hi)) = (shown.iter().map(|x| x.key).min(), shown.iter().map(|x| x.key).max()) else { continue };
        // At least a sixth of room, so one repeated note sits in the middle instead of at an edge.
        let span = (hi - lo).max(6) as f32;
        let mid = (lo as f32 + hi as f32) / 2.0;
        let (pad, h) = (DASH_H + 3.0, ys.end - ys.start);
        for x in shown {
            let (a, c) = (at(x.start), at(x.start + x.len));
            let f0 = a.min(c).max(own) as u64;
            let f1 = a.max(c).min(end).max(f0 as i64) as u64;
            if (f1 as f64) < start || f0 as f64 > view_end {
                continue;
            }
            let px0 = x0 + ((f0 as f64 - start) / fpp) as f32;
            let px1 = (x0 + ((f1 as f64 - start) / fpp) as f32).max(px0 + 2.0);
            let y = ys.end - pad - ((x.key as f32 - mid) / span + 0.5) * (h - 2.0 * pad);
            let color = if in_ranges(picked, (px0 + px1) / 2.0) { hot } else { base };
            if x.bend.points().len() > 1 {
                // A sung note that glides: the dash follows its curve (`bend`: how far off the note it is at a frame of the timeline).
                let bend = |f: u64| {
                    let own = (f as i64 - b.offset as i64) as u64 + b.start;
                    x.bend.at(geo.as_ref().map_or(own, |(ds, g)| ds + g.to_dry(own)).saturating_sub(x.start) as u32)
                };
                // Clamped to the lane: a wide glide or an octave slip of the tracker must not leave the block.
                let (top, bot) = (ys.start + DASH_H / 2.0, ys.end - DASH_H / 2.0);
                let to_pos = |f: u64, cents: i16| pos2(x0 + ((f as f64 - start) / fpp) as f32, (y + (-(cents as f32) / 100.0) / span * (h - 2.0 * pad)).clamp(top, bot));
                let mut pts = vec![to_pos(f0, bend(f0)), to_pos(f1, bend(f1))];
                pts.extend(x.bend.points().iter().map(|&(t, c)| (at(x.start + t as u64), c)).filter(|(f, _)| (f0 as i64..f1 as i64).contains(f)).map(|(f, c)| to_pos(f as u64, c)));
                pts.sort_by(|a, b| a.x.total_cmp(&b.x)); // a reversed take runs the other way
                p.add(egui::Shape::line(pts, Stroke::new(DASH_H, color)));
                continue;
            }
            p.rect_filled(Rect::from_min_max(pos2(px0, y - DASH_H / 2.0), pos2(px1, y + DASH_H / 2.0)), 1, color);
        }
    }
}

/// One waveform column at `x`.
fn column(mesh: &mut Mesh, x: f32, mn: f32, mx: f32, color: egui::Color32, y_of: &dyn Fn(f32) -> f32) {
    let (top, bot) = (y_of(mx), y_of(mn).max(y_of(mx) + 1.0));
    mesh.add_colored_rect(Rect::from_min_max(pos2(x, top), pos2(x + 1.0, bot)), color);
}

/// One bar per pixel column from the live bins (a bin is 5 ms at 48 kHz: fine even zoomed in).
fn draw_live(p: &egui::Painter, l: &LiveTake, x0: f32, width: f32, start: f64, fpp: f64, y_of: &dyn Fn(f32) -> f32) {
    let per_bin = peaks::BIN as f64 * l.ratio;
    let first = (((l.at as f64 - start) / fpp).floor() as f32).max(0.0);
    let last = (((l.at + l.len) as f64 - start) / fpp).ceil() as f32;
    let mut mesh = Mesh::default();
    let mut px = first;
    while px < last.min(width) {
        let f0 = start + px as f64 * fpp - l.at as f64;
        let a = (f0 / per_bin).floor().max(0.0) as usize;
        let b = (((f0 + fpp) / per_bin).ceil() as usize).max(a + 1).min(l.bins.len());
        if a < b {
            let (mn, mx) = l.bins[a..b].iter().fold((f32::INFINITY, f32::NEG_INFINITY), |m, v| (m.0.min(v.0), m.1.max(v.1)));
            column(&mut mesh, x0 + px, mn, mx, REC, y_of);
        }
        px += 1.0;
    }
    p.add(mesh);
}

/// Zoomed in past one sample per pixel: the sample line itself (channels averaged, or channel `ch`).
#[allow(clippy::too_many_arguments)]
fn draw_samples(p: &egui::Painter, track: &Track, x0: f32, width: f32, start: f64, fpp: f64, y_of: &dyn Fn(f32) -> f32, (base, hot): (Color32, Color32), picked: &[Range<f32>], ys: Range<f32>, ch: Option<usize>) {
    let view_end = start + width as f64 * fpp;
    for b in &track.blocks {
        let f0 = (start.floor() as u64).max(b.offset);
        let f1 = ((view_end.ceil() as u64) + 1).min(b.end());
        if f0 >= f1 || !b.source.is_loaded() || b.notes().is_some() {
            continue;
        }
        let env = b.env();
        let pts: Vec<egui::Pos2> = (f0..f1)
            .map(|f| {
                let i = (b.start + f - b.offset) as usize;
                let v = match ch {
                    Some(c) => b.source.data[c][i],
                    None => b.source.data.iter().map(|c| c[i]).sum::<f32>() / b.source.data.len() as f32,
                };
                let v = if env.is_flat() { v } else { v * env.at((f - b.offset) as i64) };
                pos2(x0 + ((f as f64 - start) / fpp) as f32, y_of(v))
            })
            .collect();
        p.add(egui::Shape::line(pts.clone(), Stroke::new(1.5, base)));
        for s in picked {
            let r = Rect::from_x_y_ranges(s.start..=s.end, ys.start..=ys.end);
            p.with_clip_rect(r.intersect(p.clip_rect())).add(egui::Shape::line(pts.clone(), Stroke::new(1.5, hot)));
        }
        if fpp < 0.25 {
            for q in pts {
                p.circle_filled(q, 2.0, base);
            }
        }
    }
}

/// Labelled major ticks at a round time step (at least ~110 px apart) and 5 minor ticks each.
fn draw_ruler(p: &egui::Painter, r: Rect, x0: f32, width: f32, start: f64, fpp: f64, rate: u32) {
    if rate == 0 {
        return;
    }
    const STEPS: [f64; 22] = [0.001, 0.002, 0.005, 0.01, 0.02, 0.05, 0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 900.0, 1800.0, 3600.0];
    let px_per_sec = rate as f64 / fpp;
    let step = STEPS.iter().copied().find(|s| s * px_per_sec >= 110.0).unwrap_or(7200.0);
    let decimals = if step >= 1.0 { 0 } else if step >= 0.1 { 1 } else if step >= 0.01 { 2 } else { 3 };
    let t0 = start / rate as f64;
    let t1 = t0 + width as f64 * fpp / rate as f64;
    let minor = step / 5.0;
    let mut k = (t0 / minor).floor() as i64;
    let tick = Stroke::new(1.0, RULER_TICK);
    loop {
        let t = k as f64 * minor;
        if t > t1 + step {
            break;
        }
        let x = x0 + ((t - t0) * px_per_sec) as f32;
        if k % 5 == 0 {
            p.vline(x, r.top() + 2.0..=r.bottom(), tick);
            p.text(pos2(x + 4.0, r.top() + 4.0), egui::Align2::LEFT_TOP, fmt_time(t.max(0.0), decimals), FontId::proportional(11.0), FAINT);
        } else {
            p.vline(x, r.bottom() - 7.0..=r.bottom(), tick);
        }
        k += 1;
    }
}

/// "m:ss" / "h:mm:ss" with `decimals` digits after the seconds.
pub fn fmt_time(secs: f64, decimals: usize) -> String {
    let scale = 10f64.powi(decimals as i32);
    let total = (secs * scale).round() as u64;
    let (whole, frac) = (total / scale as u64, total % scale as u64);
    let (h, m, s) = (whole / 3600, whole / 60 % 60, whole % 60);
    let mut out = if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") };
    if decimals > 0 {
        out.push_str(&format!(".{frac:0decimals$}"));
    }
    out
}

/// Frames as "m:ss.mmm".
pub fn fmt_frames(frames: u64, rate: u32) -> String {
    fmt_time(frames as f64 / rate.max(1) as f64, 3)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follow_stops_after_a_manual_scroll_until_the_playhead_is_back() {
        let mut w = Wave::new(View { start: 0.0, fpp: 1.0 });
        w.width = 100.0;
        w.follow(500);
        assert_eq!(w.view.start, 495.0, "pages forward");
        w.stop_following();
        w.view.start = 0.0;
        w.follow(50);
        assert!(w.free, "still in view: the user just scrolled");
        w.follow(500);
        assert_eq!(w.view.start, 0.0, "the user looks elsewhere");
        w.follow(50);
        assert!(!w.free, "playhead back in view");
        w.follow(500);
        assert_eq!(w.view.start, 495.0, "follows again");
    }

    #[test]
    fn zoom_out_reaches_an_hour_or_the_whole_song_and_a_wide_view_keeps_the_song_left() {
        let rate = 48_000u32;
        let mut w = Wave::new(View { start: 0.0, fpp: 1e12 });
        w.width = 1000.0;
        // A 4 s song: the furthest zoom-out is an hour across, the song at the left.
        w.clamp(4 * rate as u64, rate);
        assert!((w.visible_frames() / rate as f64 - 3600.0).abs() < 1.0, "{}", w.visible_frames() / rate as f64);
        w.view.start = 90_000.0;
        w.clamp(4 * rate as u64, rate);
        assert_eq!(w.view.start, 0.0, "a view wider than the song keeps it at the left");
        // A 2 h song: the whole song plus 10 %.
        w.view.fpp = 1e12;
        w.clamp(7200 * rate as u64, rate);
        assert!((w.visible_frames() / (7200.0 * rate as f64) - END_MARGIN).abs() < 1e-6);
        // A first view fits the song.
        let mut w = Wave::new(View::default());
        w.width = 1000.0;
        w.clamp(10 * rate as u64, rate);
        assert!((w.visible_frames() / rate as f64 - 10.0).abs() < 0.01);
    }

    #[test]
    fn zooming_out_then_in_comes_back_to_the_same_view() {
        let (rate, len) = (48_000u32, 180 * 48_000u64);
        for (start, notches) in [(0.0, 1), (62.5 * rate as f64, 10)] {
            let mut w = Wave::new(View { start, fpp: 1132.5 });
            w.width = 1280.0;
            for by in [-1.0, 1.0] {
                (0..notches).for_each(|_| w.zoom(by, 900.0, 0.0, len, rate));
            }
            assert!((w.view.start - start).abs() <= 1.0 && (w.view.fpp - 1132.5).abs() < 1e-6, "{start}: {:?}", w.view);
        }
    }

    #[test]
    fn what_is_dragged_sticks_to_every_edge_the_start_and_the_playhead() {
        let block = |offset, len| Block { offset, start: 0, len, source: std::sync::Arc::new(crate::core::model::Source::new(1000, vec![vec![0.0; len as usize]], Default::default())), fx: None, name: None };
        let p = Project { sample_rate: 1000, channels: 1, tracks: vec![Track::new("a", vec![block(500, 300)]), Track::new("b", vec![block(2000, 100)])], ..Default::default() };
        assert_eq!(magnets(&p, Some(1500), &[(1, 0)]), [0, 500, 800, 1500], "not the edges of what is dragged");
        let to = magnets(&p, None, &[]);
        assert_eq!([(790, 12), (790, 5), (3, 12), (2095, 12)].map(|(raw, thr)| snap(raw, &to, thr)), [800, 790, 0, 2100]);
        assert_eq!(snap(800, &to, -1), 800);
        // A span of 100: its start, then its end, on an edge of another track.
        assert_eq!([495, 405].map(|raw| snap_to(raw, (0, 100), &to, 12, None)), [Some(500), Some(400)]);
    }

    #[test]
    fn the_view_stays_when_the_song_gets_shorter() {
        let mut w = Wave::new(View { start: 50_000.0, fpp: 100.0 });
        w.width = 1000.0;
        w.clamp(100_000, 1000);
        w.clamp(60_000, 1000);
        assert_eq!(w.view.start, 50_000.0);
        w.clamp(20_000, 1000);
        assert_eq!(w.view.start, 15_000.0, "the end of the song stays on screen");
    }

    #[test]
    fn lane_and_drop_target_from_heights() {
        // Three tracks of 104, 48 and 300 px: a file over a lane goes into it, else a new track.
        let tops = [0.0, 104.0, 152.0, 452.0];
        assert_eq!(lane_index(&tops, -1.0), None, "over the ruler");
        assert_eq!(lane_index(&tops, 0.0), Some(0));
        assert_eq!(lane_index(&tops, 103.9), Some(0));
        assert_eq!(lane_index(&tops, 104.0), Some(1));
        assert_eq!(lane_index(&tops, 200.0), Some(2));
        assert_eq!(lane_index(&tops, 452.0), None, "the row under the tracks");
        let mut w = Wave::new(View::default());
        let p = crate::core::edit::add_track(&Project::default(), 1).project;
        w.heights.insert(p.tracks[1].id, 250.0);
        assert_eq!(w.tops(&p), vec![0.0, TRACK_H, TRACK_H + 250.0]);
    }

    #[test]
    fn a_take_opens_a_30_second_view_that_follows_by_pages_and_keeps_a_manual_zoom() {
        let rate = 48_000u64;
        let mut w = Wave::new(View::default());
        w.width = 1000.0;
        // A new song: nothing laid out yet. R opens 30 s with the take's start near the left edge.
        w.open_for_take(rate as u32, 0);
        w.apply_take_open();
        let secs = |w: &Wave| w.visible_frames() / rate as f64;
        assert!((secs(&w) - 30.0).abs() < 0.01 && w.view.start == 0.0, "{} s from {}", secs(&w), w.view.start);
        let fpp = w.view.fpp;
        let mut starts = vec![w.view.start];
        for k in 0..6000u64 {
            w.follow(k * rate / 100); // a 60 s take, a reading every 10 ms
            w.clamp(80 * rate, rate as u32);
            starts.push(w.view.start);
        }
        let moves = starts.windows(2).filter(|p| p[1] != p[0]).count();
        assert!(starts.windows(2).all(|p| p[1] >= p[0]) && (1..=3).contains(&moves) && w.view.fpp == fpp, "{moves} page turns, fpp {} -> {}", fpp, w.view.fpp);
        // A view already wider than 10 s is the user's: it stays.
        let mut v = Wave::new(View { start: 5.0, fpp: 20.0 * rate as f64 / 1000.0 });
        v.width = 1000.0;
        v.open_for_take(rate as u32, 7 * rate);
        v.apply_take_open();
        assert_eq!(v.view, View { start: 5.0, fpp: 20.0 * rate as f64 / 1000.0 });
        // A manual scroll or zoom during the take stops the following.
        w.view = View { start: 0.0, fpp: fpp / 2.0 };
        w.stop_following();
        w.follow(50 * rate);
        assert_eq!(w.view, View { start: 0.0, fpp: fpp / 2.0 });
    }

    #[test]
    fn time_format() {
        assert_eq!(fmt_time(0.0, 0), "0:00");
        assert_eq!(fmt_time(41.2, 3), "0:41.200");
        assert_eq!(fmt_time(6485.3, 3), "1:48:05.300");
        assert_eq!(fmt_time(59.9996, 3), "1:00.000");
        assert_eq!(fmt_frames(48_000 * 90, 48_000), "1:30.000");
    }
}

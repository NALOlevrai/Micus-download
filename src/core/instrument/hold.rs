//! How a note holds its level while it is held (the gamepad, see `NoteEvent::Hold`). A recording dies away, and its envelope after
//! it: the first is made up for by `Held`, worked out once when the recording is loaded; the envelopes stop falling (`stays`). The
//! attack and the first fall stay as they are.

use super::bank::{Pcm, Zone};

/// Frames of the recording between two gains.
const HOP: usize = 256;
/// The level is measured over this long (s): longer than the slowest wave, shorter than a fall.
const WINDOW: f32 = 0.08;
/// Where the recording is held, under its loudest moment so far (-2 dB).
const UNDER: f32 = 0.8;
/// The most a recording is raised (14 dB): past that its noise comes up with it.
const MOST: f32 = 5.0;
/// The same for a loop of the bank that nothing better replaces.
const MOST_LOOP: f32 = 30.0;
/// A sound without a loop goes back to its own level over its last moments (s), so that it ends as it was recorded.
pub const END: f32 = 0.3;
/// The way to the loop's one gain (s).
const TO_LOOP: f32 = 0.05;
/// The loop made in a recording that dies away: how much of its wraps is a crossfade (s), its longest (s), and how alike its two ends
/// must be (0..1): a noise has no such place, and plays to its end.
const FADE: f32 = 0.12;
const LONGEST: f32 = 1.5;
const ALIKE: f32 = 0.6;

/// An envelope that falls further than this (-5 dB) stops there, or this long after the note began (s). One that does not is left alone.
const FLOOR: f32 = 0.56;
const SETTLED: f32 = 0.4;

/// True once an envelope at `level`, on its way to `sustain`, stops falling, `secs` after its note began.
pub fn stays(level: f32, sustain: f32, secs: f32) -> bool {
    sustain < FLOOR && (level <= FLOOR || secs >= SETTLED)
}

/// What a zone plays when its note must hold.
#[derive(Clone)]
pub struct Held {
    /// What raises the recording, every `HOP` frames from its first one.
    gains: Box<[f32]>,
    /// A loop in the place of the zone's own: from, to, frames of crossfade.
    pub looped: Option<(usize, usize, usize)>,
}

impl Held {
    /// `own_loop`: only the zone's own loop will do (a dropped sample: its Loop is a setting).
    pub fn new(pcm: &Pcm, z: &Zone, own_loop: bool) -> Held {
        let end = z.end.min(pcm.data.len());
        let secs = |s: f32| (s * pcm.rate as f32) as usize;
        let power = |a: usize, b: usize| pcm.data[a..b.max(a)].iter().map(|&v| (v as f64).powi(2)).sum::<f64>();
        let hops: Vec<f64> = (0..end.div_ceil(HOP)).map(|i| power(i * HOP, (i * HOP + HOP).min(end))).collect();
        let (near, first) = ((secs(WINDOW) / 2 / HOP).max(1), z.start / HOP);
        let raise = |loudest: f32, now: f32| (UNDER * loudest / now.max(1.0)).max(1.0);
        // The loudest moment so far, and where it was.
        let (mut loudest, mut top) = (0f32, first);
        let mut gains = vec![1.0; hops.len() + 1];
        let own = z.looped.map(|(from, to)| (from, (power(from, to) / (to - from) as f64).sqrt() as f32));
        let mut faded = end;
        let last = own.map_or(hops.len(), |l| (l.0 / HOP + 1).min(hops.len()));
        for (i, gain) in gains.iter_mut().enumerate().take(last).skip(first) {
            let (a, b) = (i.saturating_sub(near).max(first), (i + near + 1).min(hops.len()));
            let now = (hops[a..b].iter().sum::<f64>() / ((b * HOP).min(end) - a * HOP) as f64).sqrt() as f32;
            if now > loudest {
                (loudest, top) = (now, i);
            }
            *gain = raise(loudest, now);
            if *gain > MOST {
                faded = faded.min(i * HOP);
                *gain = MOST;
            }
        }
        // One gain for the whole loop: a step where it wraps would be heard each time around.
        let own = own.map(|(from, level)| (from, raise(loudest.max(level), level)));
        let made = if own_loop || own.is_some_and(|l| l.1 <= MOST) { None } else { find_loop(&pcm.data[..end], top * HOP, faded, secs(FADE), secs(LONGEST)) };
        if let (None, Some((from, g))) = (made, own) {
            let way = secs(TO_LOOP) as f32;
            for (i, o) in gains.iter_mut().enumerate().skip(first) {
                *o += (g.min(MOST_LOOP) - *o) * (((i * HOP) as f32 - (from as f32 - way)) / way).clamp(0.0, 1.0);
            }
        }
        Held { gains: gains.into(), looped: made }
    }

    /// The gain at frame `pos`.
    pub fn at(&self, pos: f64) -> f32 {
        let i = (pos as usize / HOP).min(self.gains.len().saturating_sub(2));
        let (a, b) = (self.gains[i], self.gains[(i + 1).min(self.gains.len() - 1)]);
        a + (b - a) * ((pos / HOP as f64 - i as f64) as f32).min(1.0)
    }
}

/// A loop in `x` that ends at `to`, after `from`: it starts where the wave is most like the one it ends with, so that the crossfade (`fade`
/// frames at most) is not heard. `None` when no place is alike enough.
fn find_loop(x: &[i16], from: usize, to: usize, fade: usize, longest: usize) -> Option<(usize, usize, usize)> {
    let room = to.checked_sub(from)?.min(longest);
    let fade = fade.min(room / 8);
    if fade < 64 {
        return None;
    }
    // Of the places `r` of `x`, the one whose `n` frames are most like the last `n`, and how alike they are.
    let best = |r: std::ops::Range<usize>, x: &[f32], n: usize| {
        let dot = |a: &[f32], b: &[f32]| {
            // Eight sums side by side: the compiler makes one instruction of them.
            let mut s = [0f32; 8];
            a.as_chunks::<8>().0.iter().zip(b.as_chunks::<8>().0).for_each(|(a, b)| (0..8).for_each(|i| s[i] += a[i] * b[i]));
            s.iter().sum::<f32>()
        };
        let q = &x[x.len() - n..];
        let all = dot(q, q);
        r.map(|a| (a, &x[a..a + n])).map(|(a, p)| (a, dot(p, q) / (dot(p, p) * all).sqrt().max(1e-9))).max_by(|a, b| a.1.total_cmp(&b.1))
    };
    // First on a quarter of the frames, then around the best one on all of them.
    const PART: usize = 4;
    let base = to - room;
    let whole: Vec<f32> = x[base..to].iter().map(|&v| v as f32).collect();
    let part: Vec<f32> = whole.as_chunks::<PART>().0.iter().map(|c| c.iter().sum()).collect();
    let (near, _) = best(part.len() / 4..part.len() * 2 / 3, &part, fade / PART)?;
    // The part has lost up to 3 frames of the end.
    let near = near * PART + whole.len() % PART;
    let (at, like) = best(near.saturating_sub(PART)..near + PART + 1, &whole, fade)?;
    (like >= ALIKE).then_some((base + at, to, fade))
}

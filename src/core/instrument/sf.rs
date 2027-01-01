//! SoundFont 2 / 3 files, the parts Micus needs: the RIFF "hydra" tables (presets, instruments, samples)
//! and where the sample data sits. Nothing is trusted: a damaged file gives an error or fewer zones, never a
//! panic, an index out of range or a huge allocation. The sample data is read on demand (`Sf::read_sample`).

// The record sizes are the format's, written as plain numbers next to the offsets they slice.
#![allow(clippy::chunks_exact_to_as_chunks)]

use crate::core::{err, Result};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

pub const GEN_N: usize = 64;

// Generator numbers (SoundFont 2.04, section 8.1.2).
pub const START_OFS: usize = 0;
pub const END_OFS: usize = 1;
pub const LOOP_START_OFS: usize = 2;
pub const LOOP_END_OFS: usize = 3;
pub const START_COARSE: usize = 4;
pub const FILTER_FC: usize = 8;
pub const END_COARSE: usize = 12;
pub const DELAY_VOL: usize = 33;
pub const ATTACK_VOL: usize = 34;
pub const HOLD_VOL: usize = 35;
pub const DECAY_VOL: usize = 36;
pub const SUSTAIN_VOL: usize = 37;
pub const RELEASE_VOL: usize = 38;
pub const KEYNUM_HOLD: usize = 39;
pub const KEYNUM_DECAY: usize = 40;
const INSTRUMENT: usize = 41;
const KEY_RANGE: usize = 43;
const VEL_RANGE: usize = 44;
pub const LOOP_START_COARSE: usize = 45;
pub const ATTENUATION: usize = 48;
pub const LOOP_END_COARSE: usize = 50;
pub const COARSE_TUNE: usize = 51;
pub const FINE_TUNE: usize = 52;
const SAMPLE_ID: usize = 53;
pub const SAMPLE_MODES: usize = 54;
pub const SCALE_TUNING: usize = 56;
pub const EXCLUSIVE: usize = 57;
pub const ROOT_KEY: usize = 58;

/// Sample types (shdr). Bit 0x10 marks an Ogg Vorbis stream (SF3).
pub const MONO: u16 = 1;
pub const RIGHT: u16 = 2;
pub const COMPRESSED: u16 = 0x10;
const ROM: u16 = 0x8000;

/// The most one chunk of the hydra may hold: a real bank's tables are about 1 MB.
const MAX_TABLE: u64 = 64 << 20;
/// One decoded sample at most (frames): ~6 min at 48 kHz, far over any real sample.
pub const MAX_SAMPLE_FRAMES: u64 = 1 << 24;
/// One compressed sample at most (bytes).
const MAX_SAMPLE_BYTES: u64 = 64 << 20;
const MAX_ZONES: usize = 20_000;

#[derive(Clone, Debug)]
pub struct Shdr {
    pub start: u32,
    pub end: u32,
    pub start_loop: u32,
    pub end_loop: u32,
    pub rate: u32,
    pub pitch: u8,
    pub correction: i8,
    pub kind: u16,
}

#[derive(Clone, Debug)]
pub struct PHdr {
    pub name: String,
    pub preset: u16,
    pub bank: u16,
    bag: u16,
}

/// A generator list: the amounts a zone sets (`None`: not set), and its key and velocity ranges.
#[derive(Clone, Copy)]
struct Gens {
    v: [Option<i32>; GEN_N],
    keys: Option<(u8, u8)>,
    vels: Option<(u8, u8)>,
}

impl Gens {
    const NONE: Gens = Gens { v: [None; GEN_N], keys: None, vels: None };

    /// `self` with every setting of `local` over it.
    fn over(&self, local: &Gens) -> Gens {
        let mut out = *self;
        for (o, l) in out.v.iter_mut().zip(local.v) {
            *o = l.or(*o);
        }
        out.keys = local.keys.or(self.keys);
        out.vels = local.vels.or(self.vels);
        out
    }
}

/// One playable zone: a sample with every generator of its preset and instrument zone combined.
#[derive(Clone, Debug)]
pub struct Zone {
    pub sample: usize,
    pub g: [i32; GEN_N],
    pub keys: (u8, u8),
    pub vels: (u8, u8),
}

pub struct Sf {
    path: PathBuf,
    /// Where the sample data (`smpl`) starts in the file, and its length in bytes.
    smpl: (u64, u64),
    pub phdr: Vec<PHdr>,
    pbag: Vec<(u16, u16)>,
    pgen: Vec<(u16, [u8; 2])>,
    inst: Vec<u16>,
    ibag: Vec<(u16, u16)>,
    igen: Vec<(u16, [u8; 2])>,
    pub shdr: Vec<Shdr>,
}

fn u16le(b: &[u8]) -> u16 {
    u16::from_le_bytes([b[0], b[1]])
}

fn u32le(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

fn bad(what: &str) -> crate::core::Error {
    crate::core::Error::Msg(format!("The instruments file is damaged ({what})"))
}

/// The default of generator `id` when neither zone sets it.
fn default_of(id: usize) -> i32 {
    match id {
        FILTER_FC => 13_500,
        DELAY_VOL..=38 => -12_000,
        SCALE_TUNING => 100,
        ROOT_KEY => -1,
        _ => 0,
    }
}

/// True for the generators a preset zone may add to the instrument's value.
fn additive(id: usize) -> bool {
    !matches!(id, START_OFS..=LOOP_END_OFS | START_COARSE | END_COARSE | LOOP_START_COARSE | LOOP_END_COARSE | SAMPLE_MODES | EXCLUSIVE | ROOT_KEY | INSTRUMENT | SAMPLE_ID | KEY_RANGE | VEL_RANGE | 46 | 47)
}

fn gens_of(list: &[(u16, [u8; 2])]) -> Gens {
    let mut g = Gens::NONE;
    for &(id, a) in list {
        let id = id as usize;
        match id {
            KEY_RANGE => g.keys = Some((a[0].min(127), a[1].min(127))),
            VEL_RANGE => g.vels = Some((a[0].min(127), a[1].min(127))),
            _ if id < GEN_N => g.v[id] = Some(i16::from_le_bytes(a) as i32),
            _ => {}
        }
    }
    g
}

fn intersect(a: Option<(u8, u8)>, b: Option<(u8, u8)>) -> Option<(u8, u8)> {
    let (a, b) = (a.unwrap_or((0, 127)), b.unwrap_or((0, 127)));
    let r = (a.0.max(b.0), a.1.min(b.1));
    (r.0 <= r.1).then_some(r)
}

/// Splits a RIFF level at `pos` (file offsets) into (id, data offset, size): stops at the first chunk that does not fit.
fn chunks(f: &mut File, from: u64, to: u64) -> Result<Vec<([u8; 4], u64, u64)>> {
    let (mut out, mut pos) = (Vec::new(), from);
    while pos + 8 <= to && out.len() < 4096 {
        let mut h = [0u8; 8];
        f.seek(SeekFrom::Start(pos))?;
        f.read_exact(&mut h)?;
        let size = u32le(&h[4..]) as u64;
        out.push(([h[0], h[1], h[2], h[3]], pos + 8, size.min(to.saturating_sub(pos + 8))));
        pos += 8 + size + (size & 1);
    }
    Ok(out)
}

fn read_table(f: &mut File, at: u64, size: u64) -> Result<Vec<u8>> {
    if size > MAX_TABLE {
        return Err(bad("a table is too big"));
    }
    let mut v = vec![0u8; size as usize];
    f.seek(SeekFrom::Start(at))?;
    f.read_exact(&mut v)?;
    Ok(v)
}

impl Sf {
    pub fn open(path: &Path) -> Result<Sf> {
        let mut f = File::open(path)?;
        let len = f.metadata()?.len();
        let mut head = [0u8; 12];
        f.read_exact(&mut head).map_err(|_| bad("too short"))?;
        if &head[..4] != b"RIFF" || &head[8..12] != b"sfbk" {
            return err("The instruments file is not a SoundFont.");
        }
        let end = (8 + u32le(&head[4..]) as u64).min(len);
        let mut sf = Sf { path: path.to_path_buf(), smpl: (0, 0), phdr: vec![], pbag: vec![], pgen: vec![], inst: vec![], ibag: vec![], igen: vec![], shdr: vec![] };
        let (mut phdr, mut inst) = (vec![], vec![]);
        for (id, at, size) in chunks(&mut f, 12, end)? {
            if &id != b"LIST" || size < 4 {
                continue;
            }
            let mut kind = [0u8; 4];
            f.seek(SeekFrom::Start(at))?;
            f.read_exact(&mut kind)?;
            for (id, at, size) in chunks(&mut f, at + 4, at + size)? {
                match (&kind, &id) {
                    (b"sdta", b"smpl") => sf.smpl = (at, size),
                    (b"pdta", _) => {
                        let t = read_table(&mut f, at, size)?;
                        let pairs = |t: &[u8]| t.chunks_exact(4).map(|r| (u16le(r), u16le(&r[2..]))).collect::<Vec<_>>();
                        let gens = |t: &[u8]| t.chunks_exact(4).map(|r| (u16le(r), [r[2], r[3]])).collect::<Vec<_>>();
                        match &id {
                            b"phdr" => phdr = t.chunks_exact(38).map(|r| (r[..20].to_vec(), u16le(&r[20..]), u16le(&r[22..]), u16le(&r[24..]))).collect(),
                            b"pbag" => sf.pbag = pairs(&t),
                            b"pgen" => sf.pgen = gens(&t),
                            b"inst" => inst = t.chunks_exact(22).map(|r| u16le(&r[20..])).collect(),
                            b"ibag" => sf.ibag = pairs(&t),
                            b"igen" => sf.igen = gens(&t),
                            b"shdr" => {
                                sf.shdr = t
                                    .chunks_exact(46)
                                    .map(|r| Shdr { start: u32le(&r[20..]), end: u32le(&r[24..]), start_loop: u32le(&r[28..]), end_loop: u32le(&r[32..]), rate: u32le(&r[36..]), pitch: r[40], correction: r[41] as i8, kind: u16le(&r[44..]) })
                                    .collect()
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
        }
        sf.phdr = phdr
            .into_iter()
            .map(|(name, preset, bank, bag): (Vec<u8>, u16, u16, u16)| PHdr { name: String::from_utf8_lossy(&name).trim_end_matches('\0').trim().to_string(), preset, bank, bag })
            .collect();
        sf.inst = inst;
        if sf.phdr.len() < 2 || sf.inst.len() < 2 || sf.shdr.len() < 2 || sf.pbag.is_empty() || sf.ibag.is_empty() {
            return Err(bad("a table is missing"));
        }
        Ok(sf)
    }

    /// The index of preset `preset` of `bank` (the last record is the end marker, not a preset).
    pub fn find(&self, bank: u16, preset: u16) -> Option<usize> {
        self.phdr[..self.phdr.len() - 1].iter().position(|p| p.bank == bank && p.preset == preset)
    }

    /// The bag range `[a, b)` of record `i` of a table whose bag start is `bags[i]`, clamped to `n` bags.
    fn range(starts: impl Fn(usize) -> Option<u16>, i: usize, n: usize) -> Option<(usize, usize)> {
        let (a, b) = (starts(i)? as usize, starts(i + 1)? as usize);
        (a <= b && b <= n).then_some((a, b))
    }

    /// The zones of a bag range: (global generators, one list per local zone).
    fn zone_lists(bags: &[(u16, u16)], gens: &[(u16, [u8; 2])], (a, b): (usize, usize), last: usize) -> (Gens, Vec<Gens>) {
        let (mut global, mut locals) = (Gens::NONE, Vec::new());
        for z in a..b {
            let (Some(&(g0, _)), Some(&(g1, _))) = (bags.get(z), bags.get(z + 1)) else { break };
            let (g0, g1) = (g0 as usize, (g1 as usize).min(gens.len()));
            if g0 > g1 {
                continue;
            }
            let g = gens_of(&gens[g0..g1]);
            if g.v[last].is_some() {
                locals.push(g);
            } else if z == a {
                global = g;
            }
        }
        (global, locals)
    }

    /// Every zone of preset `p` (an index from `find`), preset and instrument settings combined. Zones with an empty key or
    /// velocity range, a sample that does not exist, or a ROM sample are left out.
    pub fn zones(&self, p: usize) -> Vec<Zone> {
        let mut out = Vec::new();
        let Some(pr) = Self::range(|i| self.phdr.get(i).map(|x| x.bag), p, self.pbag.len().saturating_sub(1)) else { return out };
        let (pglobal, plocals) = Self::zone_lists(&self.pbag, &self.pgen, pr, INSTRUMENT);
        for pz in plocals {
            let pz = pglobal.over(&pz);
            let Some(i) = pz.v[INSTRUMENT].filter(|i| *i >= 0).map(|i| i as usize) else { continue };
            let Some(ir) = Self::range(|k| self.inst.get(k).copied(), i, self.ibag.len().saturating_sub(1)) else { continue };
            let (iglobal, ilocals) = Self::zone_lists(&self.ibag, &self.igen, ir, SAMPLE_ID);
            for iz in ilocals {
                let iz = iglobal.over(&iz);
                let (Some(keys), Some(vels)) = (intersect(iz.keys, pz.keys), intersect(iz.vels, pz.vels)) else { continue };
                let Some(sample) = iz.v[SAMPLE_ID].filter(|s| *s >= 0).map(|s| s as usize).filter(|s| s + 1 < self.shdr.len()) else { continue };
                if self.shdr[sample].kind & ROM != 0 {
                    continue;
                }
                let g = std::array::from_fn(|id| iz.v[id].unwrap_or(default_of(id)) + if additive(id) { pz.v[id].unwrap_or(0) } else { 0 });
                out.push(Zone { sample, g, keys, vels });
                if out.len() >= MAX_ZONES {
                    return out;
                }
            }
        }
        out
    }

    /// The samples of sample `i` as mono 16-bit frames and their sample rate, decoded when the file keeps them compressed.
    /// Loop points of the sample are not touched here.
    pub fn read_sample(&self, i: usize) -> Result<(Vec<i16>, u32)> {
        let s = self.shdr.get(i).ok_or_else(|| bad("a sample is missing"))?;
        if s.end <= s.start || s.rate == 0 || s.rate > 400_000 {
            return Err(bad("a sample has no length"));
        }
        let mut f = File::open(&self.path)?;
        let compressed = s.kind & COMPRESSED != 0;
        // SF3: byte offsets into smpl. SF2: frame offsets, 2 bytes each.
        let (from, bytes) = if compressed { (s.start as u64, (s.end - s.start) as u64) } else { (s.start as u64 * 2, (s.end - s.start) as u64 * 2) };
        if bytes > MAX_SAMPLE_BYTES || from + bytes > self.smpl.1 {
            return Err(bad("a sample is outside the sample data"));
        }
        let mut raw = vec![0u8; bytes as usize];
        f.seek(SeekFrom::Start(self.smpl.0 + from))?;
        f.read_exact(&mut raw)?;
        if !compressed {
            return Ok((raw.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect(), s.rate));
        }
        decode_vorbis(raw, s.rate)
    }
}

/// An Ogg Vorbis stream (one SF3 sample) to mono 16-bit frames; a stereo stream keeps its first channel.
fn decode_vorbis(raw: Vec<u8>, rate: u32) -> Result<(Vec<i16>, u32)> {
    use symphonia::core::{
        codecs::audio::AudioDecoderOptions,
        errors::Error as SymError,
        formats::{probe::Hint, FormatOptions, TrackType},
        io::MediaSourceStream,
        meta::MetadataOptions,
    };
    let mss = MediaSourceStream::new(Box::new(std::io::Cursor::new(raw)), Default::default());
    let mut hint = Hint::new();
    hint.with_extension("ogg");
    let mut format = symphonia::default::get_probe().probe(&hint, mss, FormatOptions::default(), MetadataOptions::default()).map_err(|_| bad("a sample is not Ogg Vorbis"))?;
    let track = format.default_track(TrackType::Audio).ok_or_else(|| bad("a sample has no sound"))?;
    let params = track.codec_params.as_ref().and_then(|p| p.audio()).ok_or_else(|| bad("a sample has no sound"))?.clone();
    let id = track.id;
    let mut decoder = symphonia::default::get_codecs().make_audio_decoder(&params, &AudioDecoderOptions::default()).map_err(|_| bad("a sample can't be decoded"))?;
    let (mut out, mut tmp, mut rate) = (Vec::new(), Vec::<Vec<f32>>::new(), rate);
    loop {
        let packet = match format.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) | Err(SymError::ResetRequired) => break,
            Err(SymError::IoError(_)) => break,
            Err(_) => return Err(bad("a sample can't be read")),
        };
        if packet.track_id != id {
            continue;
        }
        let Ok(buf) = decoder.decode(&packet) else { continue };
        rate = buf.spec().rate();
        buf.copy_to_vecs_planar::<f32>(&mut tmp);
        let Some(first) = tmp.first() else { continue };
        out.extend(first.iter().map(|x| (x.clamp(-1.0, 1.0) * 32767.0).round() as i16));
        if out.len() as u64 > MAX_SAMPLE_FRAMES {
            return Err(bad("a sample is too long"));
        }
    }
    if out.is_empty() {
        return Err(bad("a sample is empty"));
    }
    Ok((out, rate))
}
